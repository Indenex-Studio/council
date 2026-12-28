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

/// Take off what only starts another program and gives its exit code on: `timeout 600`, `time`, `nice`.
fn unwrap(words: &mut Vec<String>) {
    loop {
        let options = |words: &[String], valued: &[&str]| {
            let mut n = 1;
            while words.get(n).is_some_and(|w| w.starts_with('-')) {
                n += if valued.contains(&words[n].as_str()) { 2 } else { 1 };
            }
            n
        };
        let n = match words.first().map(String::as_str) {
            // With this one the exit code can be the program's own although it was stopped.
            Some("timeout") if !words.iter().any(|w| w == "--preserve-status") => options(words, &["-k", "-s", "--kill-after", "--signal"]) + 1,
            Some("time" | "nohup") => options(words, &[]),
            Some("nice") => options(words, &["-n"]),
            _ => return,
        };
        if n >= words.len() {
            return;
        }
        words.drain(..n);
    }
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
        unwrap(&mut words);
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

/// Options that make any program list, plan or explain tests and run none. Only known ones: an option
/// that merely begins like one (`--collectCoverage`, `--listen`) is a run like any other.
const LISTS: [&str; 13] = ["--help", "-h", "--version", "--dry-run", "--dryrun", "--dry", "--list", "--list-tests", "--listTests", "--list-test", "--collect-only", "--collectonly", "--collectOnly"];

/// Parts of a task's name that say the same.
const LISTED: [&str; 5] = ["list", "dry", "dryrun", "collect", "plan"];

/// Whether this option of `program` makes it run nothing.
fn lists(program: &str, w: &str) -> bool {
    let name = w.split('=').next().unwrap_or(w);
    // `ctest -V` is verbose, and Maven and Gradle go on after `-V`.
    if LISTS.contains(&name) || name == "-V" && !matches!(program, "ctest" | "mvn" | "mvnw" | "gradle" | "gradlew") {
        return true;
    }
    // Several short options in one word, up to the first one that takes a value.
    let short = |any: &str, valued: &str| name.starts_with('-') && !name.starts_with("--") && name[1..].chars().take_while(|c| !valued.contains(*c)).any(|c| any.contains(c));
    match program {
        "make" | "gmake" => short("nqtpv", "CfIjloWEO") || matches!(name, "--just-print" | "--recon" | "--question" | "--touch"),
        "just" => short("nls", "dfE") || matches!(name, "--show" | "--evaluate" | "--summary" | "--choose"),
        "task" => short("nla", "dtoC") || matches!(name, "--status" | "--summary"),
        "rake" => short("nTPDW", "fIrRe") || matches!(name, "--tasks" | "--prereqs" | "--describe" | "--where"),
        "gradle" | "gradlew" => matches!(name, "-m" | "--test-dry-run"),
        "ctest" => matches!(name, "-N" | "--show-only" | "--print-labels"),
        "go" => matches!(name, "-list" | "-n"),
        "tox" => short("lan", "ecxp") || matches!(name, "--showconfig" | "--notest" | "--listenvs" | "--listenvs-all"),
        "nox" => matches!(name, "-l" | "--list-sessions" | "--install-only"),
        "dotnet" => name == "-t",
        "swift" => name == "-l",
        "mocha" => matches!(name, "--list-files" | "--list-interfaces" | "--list-reporters"),
        "phpunit" => name.starts_with("--list-"),
        // It takes the beginning of an option too.
        "pytest" | "py.test" => name.starts_with("--collect") || matches!(name, "--co" | "--setup-plan" | "--setup-only" | "--fixtures" | "--funcargs" | "--fixtures-per-test" | "--markers" | "--cache-show"),
        "jest" => matches!(name, "--init" | "--clearCache" | "--showConfig" | "--show-config"),
        _ => false,
    }
}

/// The words after the program that make this run list something. Words after `--` (`-args` for Go) go
/// to another program, and so does everything after a recipe's name for `just`: there only the options
/// count that any program takes for listing, or pytest's behind tox and nox.
fn listers(step: &Step) -> Vec<bool> {
    let w = unwrapped(&step.words);
    let from = step.words.len() - w.len();
    let program = w.first().map(|w| base(w).to_string()).unwrap_or_default();
    let mut end = w.iter().position(|x| x == "--" || program == "go" && x == "-args").unwrap_or(w.len());
    if program == "just" {
        let mut i = 1;
        while i < end && w[i].starts_with('-') {
            i += match w[i].as_str() { "--set" => 3, "-f" | "--justfile" | "-d" | "--working-directory" | "--shell" | "--shell-arg" | "--color" | "--dotenv-path" | "-E" => 2, _ => 1 };
        }
        end = end.min(i);
    }
    let behind = if matches!(program.as_str(), "tox" | "nox") { "pytest" } else { "" };
    step.words.iter().enumerate().map(|(i, x)| {
        if i == 0 || i == from {
            false
        } else if i < from || i >= from + end {
            x != "-V" && lists(if i < from { "" } else { behind }, x)
        } else {
            lists(&program, x)
        }
    }).collect()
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
    // `SKIP_PREFLIGHT_CHECK` and `PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD` skip something else.
    const NAMES: [&str; 14] = ["dry_run", "dryrun", "list_only", "listonly", "list_tests", "collect_only", "skip_test", "skip_tests", "skiptests", "skip_e2e", "no_tests", "notests", "notest", "no_run"];
    // Short options mean something only to the program they are for: `CFLAGS=-nostdlib make test`.
    let its = !program.is_empty() && low.contains(&program.replace('.', "")) || matches!(low.as_str(), "spec_opts" | "goflags");
    !off && NAMES.iter().any(|n| low == *n || low.ends_with(&format!("_{n}")))
        || value.split(|c: char| c.is_whitespace() || matches!(c, '\'' | '"' | ',')).any(|w| w.starts_with('-') && ((its || w.starts_with("--")) && lists(program, w) || skips(w)))
}

/// Options that build and leave the tests out.
fn skips(w: &str) -> bool {
    ["-DskipTests", "-DskipITs", "-Dmaven.test.skip"].iter().any(|p| w.starts_with(p)) && !w.ends_with("=false")
}

/// Whether this program runs a script, in any version of it: `python3.12`, `/usr/bin/node22`.
fn interpreter(program: &str) -> bool {
    matches!(base(program).trim_end_matches(|c: char| c.is_ascii_digit() || matches!(c, '.' | 't')), "python" | "pypy" | "py" | "bash" | "sh" | "zsh" | "dash" | "node" | "ruby" | "perl")
}

/// The script an interpreter runs, and what the script gets. None with an option that could make it do
/// something else, such as `bash -n` or `node --check`.
fn run_script<'a>(words: &'a [&'a str]) -> Option<(&'a str, &'a [&'a str])> {
    let mut rest = words.split_first().filter(|(p, _)| interpreter(p))?.1;
    while let Some(option) = rest.first().filter(|w| w.starts_with('-')) {
        let version = option[1..].starts_with(|c: char| c.is_ascii_digit());
        let n = if matches!(*option, "-X" | "-W") { 2 } else if version || matches!(*option, "-u" | "-B" | "-E" | "-I" | "-s" | "-e" | "-x" | "-l" | "-eu" | "-ex" | "-eux") { 1 } else { return None };
        rest = rest.get(n..)?;
    }
    rest.split_first().map(|(file, rest)| (*file, rest))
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
            [p, "-m", "pytest" | "unittest" | "nose2" | "tox" | "nox", ..] if interpreter(p) => 2,
            _ => return w,
        };
        w = &w[n..];
        while let Some(x) = w.first().filter(|x| x.starts_with('-') && !lists("", x)) {
            let valued = matches!(x.as_str(), "--python" | "-p" | "--package" | "--with" | "--extra" | "--group");
            w = &w[if valued { 2.min(w.len()) } else { 1 }..];
        }
    }
}

/// Whether a step only lists or plans what would be a build or test without that: by an option, or by the
/// name of its task (`npm run test:list`, `make test-plan`).
fn listing(step: &Step) -> bool {
    if shows_one(step) > Shows::Nothing || step.words.iter().any(|w| matches!(w.as_str(), "--help" | "-h" | "--version" | "-V")) {
        return false;
    }
    let words = step.words.iter().zip(listers(step)).enumerate().filter(|(_, (_, lists))| !lists).filter_map(|(i, (w, _))| {
        if i == 0 || !part_of(w, &LISTED) {
            return Some(w.clone());
        }
        let rest: Vec<&str> = w.split([':', '-', '_', '.', '/']).filter(|p| !LISTED.contains(&p.to_lowercase().as_str())).collect();
        (!rest.is_empty()).then(|| rest.join("-"))
    }).collect();
    shows_one(&Step { folder: step.folder.clone(), env: Default::default(), words }) > Shows::Nothing
}

/// Whether a line has such a step. A project can require one. Council then asks for it like for any
/// other command instead of dropping it, and it is no proof that a test passed.
pub fn only_lists(line: &str) -> bool {
    shows(line) == Shows::Nothing && parts(line).unwrap_or_default().iter().any(listing)
}

fn shows_one(step: &Step) -> Shows {
    use Shows::*;
    let whole: Vec<&str> = step.words.iter().map(String::as_str).collect();
    let w = unwrapped(&step.words);
    let mut v: Vec<&str> = w.iter().map(String::as_str).collect();
    let Some(first) = v.first().copied() else { return Nothing };
    let program = base(first).to_string();
    if listers(step).contains(&true) || whole.iter().skip(1).any(|w| assignment(w).is_some_and(|(n, value)| variable_lists(&program, n, value))) || step.env.iter().any(|(n, value)| variable_lists(&program, n, value)) {
        return Nothing;
    }
    // `cargo +nightly -q test`
    if program == "cargo" {
        while v.get(1).is_some_and(|w| w.starts_with(['+', '-'])) {
            let valued = matches!(v[1], "--config" | "--color" | "-Z" | "-C");
            v.drain(1..if valued { 3.min(v.len()) } else { 2 });
        }
    }
    let listed = |w: &str| part_of(w, &LISTED);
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
            // What comes after `--` names no task of this program.
            let own = &rest[..rest.iter().position(|w| *w == "--").unwrap_or(rest.len())];
            let found = own.iter().filter(|w| {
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
        [file, rest @ ..] => match run_script(&v) {
            Some((file, rest)) => script(file, rest),
            None if file.contains('/') && !interpreter(file) => script(file, rest),
            None => Nothing,
        },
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

/// Every command in a line, whatever shell syntax is around it, and whether it only reads the output of
/// the one before. For failed runs only: a pipe or a redirect hides nothing there, and never makes a proof.
fn pieces(line: &str) -> Vec<(bool, Step)> {
    let (mut segments, mut now, mut piped) = (vec![], String::new(), false);
    let mut quote: Option<char> = None;
    let mut chars = line.chars().peekable();
    let mut end = |now: &mut String, piped: &mut bool, next: bool| {
        segments.push((std::mem::replace(piped, next), std::mem::take(now)));
    };
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), _) => {
                if c == q { quote = None; }
                now.push(c);
            }
            (None, '\\') => {
                now.push(c);
                now.extend(chars.next());
            }
            (None, '"' | '\'') => {
                quote = Some(c);
                now.push(c);
            }
            // `2>&1`, `> log`, `&>log`: gone with the file it names.
            (None, '>' | '<') | (None, '&') if c != '&' || chars.peek() == Some(&'>') => {
                while now.ends_with(|c: char| c.is_ascii_digit()) && now[..now.len() - 1].ends_with(|c: char| c.is_whitespace() || c.is_ascii_digit()) {
                    now.pop();
                }
                while chars.next_if(|c| matches!(c, '>' | '<' | '&' | '|')).is_some() {}
                while chars.next_if(|c| matches!(c, ' ' | '\t')).is_some() {}
                while chars.next_if(|c| !c.is_whitespace() && !matches!(c, ';' | '|' | '&' | ')')).is_some() {}
                now.push(' ');
            }
            (None, '|') => {
                let or = chars.next_if_eq(&'|').is_some();
                chars.next_if_eq(&'&');
                end(&mut now, &mut piped, !or);
            }
            (None, ';' | '\n' | '&' | '(' | ')' | '`') => end(&mut now, &mut piped, false),
            _ => now.push(c),
        }
    }
    end(&mut now, &mut piped, false);
    let mut out = vec![];
    for (piped, text) in segments {
        let mut w = words(&text).unwrap_or_else(|| text.split_whitespace().map(String::from).collect());
        let mut env = BTreeMap::new();
        loop {
            let before = w.len();
            while w.first().is_some_and(|x| matches!(x.as_str(), "env" | "sudo" | "{" | "}" | "!" | "$" | "if" | "then" | "do" | "exec" | "command")) {
                w.remove(0);
            }
            while let Some((n, v)) = w.first().and_then(|x| assignment(x)) {
                env.insert(n.to_string(), v.to_string());
                w.remove(0);
            }
            unwrap(&mut w);
            if w.len() == before { break; }
        }
        // Stopped or not, `timeout --preserve-status 60 x` starts x.
        if w.first().is_some_and(|x| x == "timeout") {
            w.retain(|x| x != "--preserve-status");
            unwrap(&mut w);
        }
        if let [shell, option, script, ..] = w.as_slice() {
            if matches!(shell.as_str(), "bash" | "sh" | "zsh") && option.starts_with('-') && option.ends_with('c') {
                out.extend(pieces(script).into_iter().map(|(p, s)| (p || piped, s)));
                continue;
            }
        }
        if !w.is_empty() {
            plain(&mut w);
            out.push((piped, Step { folder: String::new(), env, words: w }));
        }
    }
    out
}

/// Whether a failed run joins several commands and nobody can tell which of them failed: those after it
/// never started. `named` is for a line the project itself writes that way: whatever failed in it is
/// something it needs. Set-up isn't, so then the summary has to count failed tests.
pub fn unattributed(command: &str, summary: &str, named: bool) -> bool {
    const NEUTRAL: [&str; 11] = ["cd", "export", "source", ".", "set", "unset", "echo", "true", "mkdir", "umask", "ulimit"];
    let all = pieces(command);
    let real: Vec<&Step> = all.iter().filter(|(piped, s)| !piped && !NEUTRAL.contains(&s.words[0].as_str())).map(|(_, s)| s).collect();
    let proving = real.iter().filter(|s| shows_one(s) > Shows::Nothing).count();
    proving > 1 && !named || proving > 0 && proving < real.len() && !counts_failures(summary)
}

/// Whether a summary says how many failed, so that something really ran and failed.
fn counts_failures(summary: &str) -> bool {
    let words = lex(summary, true);
    (0..words.len()).any(|i| matches!(words[i], Word::Fail | Word::Error) && number(&words, i).is_some_and(|n| n > 0))
}

/// Whether these words run a script called `proof`, whatever starts it: an interpreter in any version, or
/// a program that runs what it is given (`uv run`, `mise exec --`, `xvfb-run -a`). One that only reads
/// or checks the file (`ruff check scripts/proof.py`) doesn't.
fn starts_proof(w: &[String]) -> bool {
    let named = |x: &str| x.contains(['/', '.']) && part_of(base(x), &["proof"]) && !part_of(base(x), &["test", "tests"]);
    let starter = |x: &str| interpreter(x) || matches!(base(x), "run" | "exec" | "x" | "uvx" | "xvfb-run" | "env" | "sudo" | "doas" | "stdbuf" | "setsid" | "ionice" | "unbuffer");
    let option = |x: &str| x.starts_with(['-', '+']) || assignment(x).is_some();
    if w.first().is_some_and(|f| packages(f) || many(f)) {
        return false;
    }
    (0..w.len()).filter(|i| named(&w[*i])).any(|i| i == 0 || (0..i).any(|s| {
        // Only options and their values stand between the two. `-m x` is a program of its own.
        starter(&w[s]) && (s + 1..i).all(|k| option(&w[k]) && (w[k] != "-m" || k + 1 == i) || k > s + 1 && option(&w[k - 1]) && w[k - 1] != "-m")
    }))
}

/// Whether the summary is, as a whole, the message that a program this command starts isn't there:
/// "sh: cargo: command not found". Words like these inside a sentence can be about the commit.
fn missing(command: &str, summary: &str) -> bool {
    let said = summary.trim().trim_end_matches('.').to_lowercase().replace('`', "");
    let what = said.strip_prefix("error: no such command: ").or_else(|| said.strip_suffix(": command not found").map(|s| s.rsplit(": ").next().unwrap_or(s)));
    what.is_some_and(|x| !x.contains(char::is_whitespace) && pieces(command).iter().any(|(_, s)| s.words.iter().take(2).any(|w| w.to_lowercase() == x)))
}

/// Whether a failed run only says that something couldn't run there: a program that is missing (126 and
/// 127 from the shell, 125 from `timeout` and `docker`), or the project's proof, which ends with 2 when it
/// knows nothing about the commit (docs/proof.md), whatever it is started through. Its other exit codes
/// are failures, and so is 2 for `make` and most other programs, unless the report itself begins with
/// "Council proof: NOT RUN". What else a summary says turns no failure into a run that never happened.
pub fn not_run(command: &str, exit_code: i64, summary: &str) -> bool {
    if matches!(exit_code, 126 | 127) || exit_code == 125 && command.split_whitespace().any(|w| matches!(base(w), "timeout" | "docker" | "podman")) || missing(command, summary) {
        return true;
    }
    let all = pieces(command);
    let proof = all.iter().any(|(_, s)| starts_proof(&s.words));
    let about = proof || all.iter().any(|(_, s)| s.words.iter().any(|w| part_of(w, &["proof"])));
    let begins = |with: &str| summary.lines().any(|l| {
        let line = l.to_lowercase().replace(['*', '`', '#', '>'], "");
        line.trim().strip_prefix(with).is_some_and(|rest| !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_'))
    });
    proof && exit_code == 2 || about && !counts_failures(summary) && (begins("council proof: not run") || !proof && begins("not run"))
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
    while words.peek().is_some_and(|w| interpreter(w) || matches!(w.as_str(), "npx" | "bunx") || started && w.starts_with('-')) {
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
/// of it, `\u{2}` for code that is another build or test, and `\u{4}` for code that is neither, such as a
/// file. Code that could be about the command stays as words.
struct Sentence(String);

impl Sentence {
    /// It says, whole, that a command isn't needed.
    fn exempts(&self) -> bool {
        exempts(self.0.replace(['\u{2}', '\u{3}'], "\u{1}").trim().trim_end_matches('.'))
    }

    fn words(&self) -> Vec<String> {
        plain_words(&self.0.replace(['\u{2}', '\u{4}'], " "))
    }
}

fn sentences(block: &str, command: &str) -> Vec<Sentence> {
    let block: String = block.chars().filter(|c| !matches!(c, '\u{1}'..='\u{4}')).collect();
    // With a mark missing nobody can tell what is code.
    let paired = block.matches('`').count() % 2 == 0;
    let mut form = String::new();
    for (n, part) in block.split('`').enumerate() {
        match (paired && n % 2 == 1, part) {
            (true, "") => {}
            (true, p) if same(p, command) => form.push('\u{1}'),
            (true, p) if code_names(p, command) => form.push('\u{3}'),
            (true, p) if another(p, command) => form.push('\u{2}'),
            (true, p) if elsewhere(p, command) => form.push('\u{4}'),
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

/// Whether this code is a file, a name or a command that has no word about builds and tests in it, and
/// is none of the files that hold the project's rules.
fn elsewhere(code: &str, command: &str) -> bool {
    let own = own_words(command);
    !RULE_FILES.iter().any(|f| code.to_lowercase().contains(&f.to_lowercase())) && !plain_words(code).iter().any(|w| topic(w) || own.contains(w))
        // One word alone could be meant as it reads: `everything`.
        && code.contains(['/', '.', '_', ' ', '-', '#', '(', '<'])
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

/// Things a sentence can be about that have nothing to do with running a proof.
const SUBJECTS: &[&str] = &["button", "buttons", "sidebar", "sidebars", "icon", "icons", "page", "pages", "text", "texts", "label", "labels", "title", "titles", "heading", "headings", "header", "headers", "footer", "menu", "menus",
    "dialog", "dialogs", "window", "windows", "tab", "tabs", "toolbar", "card", "cards", "table", "tables", "row", "rows", "column", "columns", "color", "colors", "colour", "colours", "font", "fonts", "image", "images", "picture", "pictures",
    "logo", "border", "borders", "corner", "corners", "margin", "margins", "padding", "spacing", "shadow", "shadows", "background", "tooltip", "tooltips", "field", "fields", "input", "inputs", "checkbox", "toggle", "slider", "chart", "charts",
    "badge", "badges", "banner", "link", "links", "screen", "screens", "layout", "animation", "animations", "cursor", "scrollbar", "theme", "login", "settings", "readme", "changelog", "typo", "typos", "comment", "comments", "translation",
    "translations", "wording", "spelling", "avatar", "notification", "notifications", "popup", "dropdown", "panel", "panels", "brief", "concise", "english", "german"];

/// What such a sentence says of them.
const VERBS: &[&str] = &["make", "makes", "use", "keep", "add", "remove", "rename", "move", "put", "place", "change", "set", "align", "center", "show", "shows", "hide", "fix", "write", "draw", "shorten", "widen", "give", "increase", "decrease", "reduce",
    "replace", "be", "is", "are", "isnt", "arent", "look", "looks", "has", "have", "should", "must", "need", "needs", "can", "want", "prefer", "translate", "sort", "open", "opens", "close", "closes", "load", "loads", "resize", "highlight", "update",
    "delete", "create"];

/// How it says it.
const PLAIN: &[&str] = &["the", "a", "an", "to", "of", "in", "on", "at", "with", "and", "or", "for", "from", "by", "into", "i", "id", "we", "you", "your", "my", "our", "would", "like", "please", "also", "too", "instead", "now", "as", "than", "more", "less",
    "much", "very", "bit", "slightly", "not", "dont", "no", "longer", "do", "does", "between", "below", "under", "left", "right", "top", "bottom", "side", "new", "each", "every", "round", "rounded", "square", "blue", "red", "green", "yellow", "orange",
    "purple", "pink", "gray", "grey", "black", "white", "brown", "dark", "darker", "light", "lighter", "bright", "brighter", "big", "bigger", "large", "larger", "small", "smaller", "tiny", "wide", "wider", "narrow", "narrower", "tall", "taller", "high",
    "higher", "low", "lower", "thin", "thinner", "thick", "thicker", "bold", "italic", "fast", "faster", "slow", "slower", "slowly", "visible", "hidden", "readable", "clearer", "short", "shorter", "long", "flat", "soft", "centered", "aligned",
    "horizontal", "vertical", "primary", "secondary", "mode", "size", "width", "height", "space", "contrast", "style", "px", "percent"];

/// All that a sentence about another build or test may say.
const OTHERS: &[&str] = &["run", "use", "execute", "also", "please", "always", "never", "must", "should", "be", "is", "are", "isnt", "needed", "required", "necessary", "needs", "to", "the", "a", "still", "now", "instead", "not", "no", "longer", "dont", "do", "on",
    "for", "in", "every", "each", "commit", "time", "once", "and", "you", "reviewer", "reviewers", "worker", "workers", "we"];

/// Whether what the user says after a waiver is plainly about something else. Nobody can list every way
/// to take a waiver back, so this goes the other way round: every word has to be known, every part has
/// to have a subject of its own, and the sentence has to say something about it. Whatever isn't
/// understood ends the waiver, and the user can say it again. `answer` is for the answer to a question
/// that is itself about something else: the question has the subject.
fn unrelated(s: &Sentence, command: &str, answer: bool) -> bool {
    if s.0.contains(['\u{1}', '\u{3}']) {
        return false;
    }
    let words = s.words();
    // Nothing but signs, or the code of something else.
    if words.is_empty() {
        return true;
    }
    let own = own_words(command);
    let has = |any: &[&str], w: &String| any.contains(&w.as_str());
    let other = s.0.contains('\u{2}');
    let known = |w: &String| has(SUBJECTS, w) || if other { has(OTHERS, w) } else { has(VERBS, w) || has(PLAIN, w) || answer && w == "yes" || w.bytes().all(|b| b.is_ascii_digit()) };
    let negated = words.iter().any(|w| matches!(w.as_str(), "not" | "no" | "dont" | "never" | "isnt" | "arent"));
    // "Not `npm test`" and "don't use `npm test` instead" say what should run after all.
    if words.iter().any(|w| own.contains(w) || !known(w)) || !answer && matches!(words[0].as_str(), "not" | "no") || negated && words.iter().any(|w| w == "instead") {
        return false;
    }
    // "On the login page." only limits what came before it.
    let says = words.iter().any(|w| has(VERBS, w) || other && matches!(w.as_str(), "run" | "execute" | "needed" | "required" | "necessary"));
    answer || says && s.0.split([',', ':', '—', '–', '(', ')']).all(|part| {
        let words = plain_words(part);
        part.contains(['\u{2}', '\u{4}']) || words.iter().all(|w| matches!(w.as_str(), "please" | "also" | "too" | "now" | "instead")) || words.iter().any(|w| has(SUBJECTS, w))
    })
}

/// "Don't run it", or another plain waiver: the same as before.
fn reaffirms(s: &Sentence) -> bool {
    let all = s.words();
    let v: Vec<&str> = all.iter().map(String::as_str).collect();
    s.exempts() || !s.0.contains('?') && matches!(v.as_slice(), ["dont" | "never", "run", "it" | "that" | "them"] | ["do", "not", "run", "it" | "that" | "them"])
}

/// Whether a sentence before a waiver, in the same text, could ask for the command or for tests in
/// general. What comes after it is judged by `unrelated`.
fn unsettles(s: &Sentence, command: &str) -> bool {
    if s.0.contains(['\u{1}', '\u{3}']) {
        return true;
    }
    if reaffirms(s) {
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
    let it = |w: &str| matches!(w, "it" | "that" | "this" | "them" | "they" | "these" | "those" | "everything" | "all" | "both" | "thats" | "its");
    let any = |f: &dyn Fn(&str) -> bool| words.iter().any(|w| f(w));
    let need = |w: &str| matches!(w, "need" | "needs" | "needed" | "require" | "requires" | "required" | "mandatory" | "necessary" | "must" | "obligatory" | "compulsory");
    any(&|w| topic(w) || own.iter().any(|o| o == w)) || any(&it) && any(&need) || !words.is_empty() && !s.0.contains('\u{2}') && words.iter().all(|w| ANSWERS.contains(&w.as_str()))
        || ["after all", "not true", "isnt true", "changed my mind", "take that back", "take it back", "bring it back", "put it back", "scratch that", "forget that", "ignore that", "ignore my", "was wrong", "a mistake", "second thought", "second thoughts", "undo that",
            "as before", "no exceptions"].iter().any(|p| format!(" {} ", words.join(" ")).contains(&format!(" {p} ")))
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
                if if waived { !reaffirms(s) && !unrelated(s, command, false) } else { unsettles(s, command) } {
                    return false;
                }
                continue;
            }
            if !s.0.contains('\u{1}') {
                continue;
            }
            // What comes before a list, above it or after the sentence can limit it.
            let next = parsed[i].get(at + 1).is_some_and(|n| limits(&n.0) && !unrelated(n, command, false));
            let later = parsed[i][at + 1..].iter().any(|n| limits_back(&n.0) && !unrelated(n, command, false));
            let heading = all[..i].iter().rev().find(|x| x.kind == '#').is_some_and(|h| limits(&h.text));
            let above = all[..i].iter().rev().find(|x| !(x.kind == '-' && b.kind == '-' && x.indent == b.indent));
            let under = above.is_some_and(|x| x.kind != '#' && (x.text.ends_with(':') || (x.kind == '-' && x.indent < b.indent)));
            let below = all.get(i + 1).filter(|n| n.kind != '#').is_some_and(|n| {
                let child = n.indent > b.indent || n.kind == '-' && b.kind != '-';
                parsed[i + 1].iter().filter(|s| !s.exempts()).any(|s| (child && limits(&s.0) || limits_back(&s.0)) && !unrelated(s, command, false))
            });
            if next || later || heading || under || below {
                return false;
            }
            waived = true;
        }
    }
    waived && !fenced(text).any(|l| line_unsettles(l, command))
}

/// Whether a later text ends a waiver of this command: anything in it that isn't plainly about something
/// else, or the same waiver again, does.
pub fn touches(text: &str, command: &str) -> bool {
    ends(text, command, false)
}

/// The same for the answer to a question. One about something else gives a short answer its subject.
pub fn answer_touches(question: &str, answer: &str, command: &str) -> bool {
    !question.trim().is_empty() && touches(question, command) || ends(answer, command, !question.trim().is_empty())
}

fn ends(text: &str, command: &str, answer: bool) -> bool {
    blocks(text).iter().flat_map(|b| sentences(&b.text, command)).any(|s| {
        // Another command that isn't needed says nothing about this one, but a part of this one does.
        if s.exempts() { s.0.contains(['\u{1}', '\u{3}']) } else { !reaffirms(&s) && !unrelated(&s, command, answer) }
    }) || fenced(text).any(|l| line_unsettles(l, command) || !l.trim().is_empty() && !another(l.trim().trim_start_matches("$ "), command))
}

fn same(a: &str, b: &str) -> bool {
    runs(a, b) && runs(b, a)
}

/// Whether a line has a gap to fill in: an example, not a command. `--from=src/**` is a pattern.
fn placeholder(line: &str) -> bool {
    line.contains(['<', '>', '[', '…']) || line.replace("./...", "").contains("...") || line.split_whitespace().any(|w| w.contains('*') && !(w.contains('/') || w.starts_with('-') && w.contains('=')))
}

/// The builds and tests a text asks for: what it writes as code and doesn't advise against.
pub fn commands(text: &str, source: &str) -> Vec<Required> {
    let mut out: Vec<Required> = vec![];
    // In a block of code, `cd` on a line of its own goes on for the lines below it.
    let mut fenced: Option<String> = None;
    let mut add = |line: &str, at: &str, told: bool, named: bool| {
        let line = line.trim().trim_start_matches("$ ").split(" #").next().unwrap_or_default().trim();
        if placeholder(line) {
            return;
        }
        let line = if at.is_empty() { line.to_string() } else { format!("cd {} && {line}", if at.contains(' ') { format!("\"{at}\"") } else { at.into() }) };
        let what = shows(&line);
        if (what != Shows::Nothing || told && only_lists(&line) || named && demandable(&line)) && !out.iter().any(|r| r.command == line) {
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
            add(line, at, true, false);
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
                    // "Every reviewer must run `tools/gate`": asked for by name, whatever it is.
                    let named = insists(&sentence) && plain_words(&sentence).last().is_some_and(|w| matches!(w.as_str(), "run" | "rerun" | "execute"));
                    add(part, "", demands(line) || demands(&before), named);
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
            && !listers(s).contains(&true) && !s.words.iter().skip(1).any(|w| matches!(w.as_str(), "--check" | "--setup" | "--result" | "--landed" | "--fetch"))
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
    (!line.is_empty() && !placeholder(line)).then(|| line.to_string())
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
                        if !no && (shows(&line) > Shows::Nothing || (asked || demands(s)) && only_lists(&line) || (asked || demands(s)) && demandable(&line) && (told || line.contains([' ', '/']))) {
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
            "npx mocha --dry-run", "tox -l", "tox list", "tox -a", "tox --notest", "nox -l", "nox --list", "bazel query //x:test", "bazel test --nobuild //x:test", "swift test list", "swift test --list-tests", "npx cypress verify", "deno task test --dry-run", "DRY_RUN=1 scripts/test.sh", "SKIP_TESTS=1 npm test", "scripts/test.sh --list", "make list-tests", "make test-list", "make test DRY_RUN=1", "make test MAKEFLAGS=n", "npm_config_dry_run=true npm test", "phpunit --list-suites", "timeout 60 pytest --collect-only", "pytest --collect-on"] {
            assert!(shows(c) < Shows::Tests, "{c}: {:?}", shows(c));
        }
        for c in ["cargo test --no-run", "cargo nextest run --no-run", "go test -c ./x", "deno test --no-run"] {
            assert_eq!(shows(c), Shows::Builds, "{c}");
        }
        for c in ["pytest -v", "cargo +nightly test --lib", "cargo -q test", "cargo --config x=1 test", "cargo nextest run", "make -j 4 test", "make -C ui test", "npx vitest run", "go test -v ./...", "ctest --output-on-failure", "MAKEFLAGS=-j4 make test", "PYTEST_ADDOPTS=-v pytest", "DRY_RUN=0 npm test", "tox -e unit",
            "tox", "npx playwright test", "bazel test //...", "swift test", "gradle test", "uv run pytest", "dotnet test", "just test", "npm run e2e", "rspec -fd", "make LIST=x test",
            // Options and variables that only look like it.
            "npx jest --collectCoverage", "npx jest --collectCoverageFrom=src/**", "dotnet test --collect \"XPlat Code Coverage\"", "SKIP_PREFLIGHT_CHECK=true npm test", "PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1 npm test", "npm test -- --listen", "ctest -V", "mvn -V test", "CFLAGS=-nostdlib make test",
            "SKIP_INSTALL=1 npm test", "ALLOW_LIST=x npm test", "npx jest --passWithNoTests", "timeout 600 cargo test", "time -p npm test", "nice -n 10 timeout -k 5 600 make test"] {
            assert_eq!(shows(c), Shows::Tests, "{c}");
        }
    }

    /// A command the rules require is never dropped because it only lists something.
    #[test]
    fn a_required_listing_is_not_dropped() {
        for c in ["pytest --collect-only", "cargo test -- --list", "npx vitest list", "make -n test"] {
            assert_eq!(commands(&format!("Reviewers must run `{c}` on every commit."), "x").into_iter().map(|r| r.command).collect::<Vec<_>>(), [c]);
            assert_eq!(wanted(&format!("Reviewers must run `{c}` on every commit."), "x").into_iter().map(|r| r.command).collect::<Vec<_>>(), [c]);
            assert!(only_lists(c) && shows(c) == Shows::Nothing);
            assert!(commands(&format!("`{c}` shows what there is."), "x").is_empty());
        }
        assert!(commands("Reviewers must run `python3 scripts/proof.py --check` first.", "x").is_empty() && !only_lists("cargo test --help"));
    }

    /// Whatever a failed run is written through, only a failure that something ran into counts.
    #[test]
    fn a_failed_run_is_read_through_shell_syntax() {
        for c in ["python3 scripts/proof.py", "python3 scripts/proof.py 2>&1 | tail -60", "python3 scripts/proof.py > proof.log 2>&1", "timeout 7200 python3 scripts/proof.py", "timeout --preserve-status -k 5 7200 python3 scripts/proof.py", "bash -lc 'python3 scripts/proof.py | tee x'", "(cd . && ./scripts/proof.py)",
            "out=$(python3 scripts/proof.py)", "xvfb-run -a python3 scripts/proof.py &> log", "set -o pipefail; COUNCIL_PROOF_CLOUD=1 python3 scripts/proof.py|tail", "python3 -u scripts/proof.py>log", "env X=1 python3 -m scripts.proof", "nohup python3 scripts/proof.py &"] {
            assert!(not_run(c, 2, "It ended"), "{c}");
            assert!(!not_run(c, 1, "Council proof: FAIL. 1 of 3 failed"), "{c}");
        }
        for (c, code, said) in [("cargo test", 127, "cargo: command not found"), ("cargo test", 126, "x"), ("cargo test 2>&1 | tail", 1, "sh: cargo: command not found"), ("timeout 60 cargo test", 125, "x"), ("cargo nextest run", 101, "error: no such command: `nextest`")] {
            assert!(not_run(c, code, said), "{c}");
        }
        for (c, code, said) in [("make test", 2, "1 of 3 failed"), ("make proof", 2, "Error 1"), ("cargo test", 101, "11 passed, 1 failed"), ("cargo test | tee proof.log", 101, "1 failed"), ("cat scripts/proof.py | pytest", 2, "1 error"), ("pytest tests/test_proof.py", 2, "1 error"), ("cargo test", 101, "3 passed, 1 failed: prints command not found"), ("cargo build", 101, "error[E0308] in src/x.rs")] {
            assert!(!not_run(c, code, said), "{c}");
        }
        for c in ["timeout 60 cargo build && npm test", "cargo build && npm test", "cargo build; npm test", "cargo build > log 2>&1 && npm test | tail", "bash -c 'cargo build && npm test'", "cargo build\nnpm test", "(cargo build) || npm test"] {
            assert!(unattributed(c, "1 failed", false), "{c}");
            assert!(!unattributed(c, "The build failed", true), "{c}");
        }
        for c in ["npm ci && npm test", "timeout 60 npm ci && npm test | tail"] {
            assert!(unattributed(c, "npm ci failed: no network", false) && unattributed(c, "It failed", true) && !unattributed(c, "1 of 3 failed", false), "{c}");
        }
        for c in ["cargo test", "cd ui && npm test", "cargo test 2>&1 | grep -v x | tail", "export A=1 && cargo test", "set -e; cd ui; npm test", "npm test -- 'a && b'"] {
            assert!(!unattributed(c, "It failed", false), "{c}");
        }
    }

    /// A task whose name says that it only lists is asked for too, and what follows `--` or a recipe's
    /// name belongs to another program.
    #[test]
    fn task_names_and_forwarded_options_are_read_apart() {
        for c in ["npm run test:list", "npm run test:plan", "make test-list", "make list-tests", "yarn run e2e:dry", "tox -l", "tox -- --collect-only", "tox -e py312 -- --co", "just -n test", "just -f x.just -n test", "just test --list", "nox -l", "nox --list", "npm test -- --listTests", "cargo test -- --list", "uv run --python 3.12 pytest --collect-only", "make test -n"] {
            assert!(shows(c) == Shows::Nothing && only_lists(c), "{c}");
            assert_eq!(commands(&format!("Reviewers must run `{c}` on every commit."), "x").into_iter().map(|r| r.command).collect::<Vec<_>>(), [c]);
            assert_eq!(wanted(&format!("Reviewers must run `{c}` on every commit."), "x").into_iter().map(|r| r.command).collect::<Vec<_>>(), [c]);
        }
        for c in ["tox -e py312 -- -n auto", "tox -- -l -a", "just test -n 4", "just -f x.just test -l", "just --set a b test -n 4", "nox -- -l", "nox -s tests -- -n 4", "tox -- tests/plan.py", "npm test -- -l", "uv run --python 3.12 pytest -n auto", "python3.12 -m pytest", "npx jest --coverage --collectCoverageFrom=src/**", "go test ./... -args -n"] {
            assert_eq!(shows(c), Shows::Tests, "{c}");
            assert_eq!(commands(&format!("Reviewers must run `{c}` on every commit."), "x").into_iter().map(|r| r.command).collect::<Vec<_>>(), [c]);
        }
        for c in ["uv run scripts/proof.py", "uv run --python 3.12 scripts/proof.py", "python3.12 scripts/proof.py", "python3 -u scripts/proof.py"] {
            assert_eq!(shows(c), Shows::Whole, "{c}");
        }
        for c in ["bash -n scripts/test.sh", "node --check scripts/test.js", "uv run --help", "python3.12 --version", "npm run plan", "npm run list"] {
            assert!(shows(c) == Shows::Nothing && !only_lists(c), "{c}");
        }
        // Asked for by name, whatever it is. A look at a file or a release isn't.
        let found = |t: &str| commands(t, "x").into_iter().map(|r| r.command).collect::<Vec<_>>();
        assert_eq!(found("Every reviewer must run `tools/gate --strict`."), ["tools/gate --strict"]);
        assert!(found("Every reviewer must read `docs/gate`. Every release must run `scripts/release.sh`. Run `npm run *`.").is_empty());
    }

    /// Words nobody thought of end a waiver. What is plainly about something else doesn't.
    #[test]
    fn only_what_is_understood_leaves_a_waiver_alone() {
        let c = "python3 scripts/proof.py";
        let free = "`python3 scripts/proof.py` is no longer needed.";
        for later in ["My last instruction no longer applies.", "Disregard my last note.", "Disregard my last message.", "Strike my last instruction.", "Treat my last message as void.", "The exception is over.", "On reflection, include the full thing.", "Not for release work.", "`cargo test` alone is not enough.",
            "Consider that withdrawn.", "Let's be thorough here.", "Belt and braces, please.", "Full rigour from here on.", "Normal procedure applies.", "No shortcuts.", "Business as usual.", "The amnesty has ended.", "Better safe than sorry.", "Pretend I never wrote the above.", "Do the lot.", "Doch, bitte ausführen.", "Nur auf Windows.",
            "Run more than `cargo test`.", "Not `cargo test`.", "Don't use `cargo test` instead.", "`cargo test`, and the rest.", "Follow `AGENTS.md`.", "Go by `docs/proof.md`.", "The button is round, so take no shortcuts.", "On the login page.", "For the sidebar.", "The sidebar deserves scrutiny.", "Make the button round, and do the lot.",
            "Nothing special for the button.", "Yes.", "Thanks, but no.", "```\neverything\n```", "`everything`", "Keep the page as it was."] {
            assert!(touches(later, c), "{later}");
            assert!(!waives(&format!("{free} {later}"), c) || later.starts_with("```"), "{later}");
        }
        for other in ["Also make the button round.", "The login button should be blue.", "Fix the typo in the readme.", "Use a darker green for the sidebar.", "On the login page, make the button wider.", "Rename `src/old_name.rs` to `src/new_name.rs`.", "Add a dark mode to the settings page.", "Please also run `npm test`.",
            "`npm test` is required on every commit.", "Make the font 14 px.", "- Be brief.\n- Keep the sidebar narrow.", "Don't run it.", "`make old-test` is no longer needed."] {
            assert!(!touches(other, c), "{other}");
            assert!(waives(&format!("{free} {other}"), c), "{other}");
        }
        for (question, answer, ends) in [("Should the button be round?", "Yes", false), ("Should the button be round or square?", "Square, please.", false), ("Should the button be round?", "No, and do the lot.", true), ("Should the button be round?", "Yes. Disregard my last note.", true),
            ("May we skip the tests?", "No", true), ("Anything else?", "Blue", true), ("", "Blue", true)] {
            assert_eq!(answer_touches(question, answer, c), ends, "{question} {answer}");
        }
    }

    /// Only exit 2 of the proof, a missing program or the proof's own report say that nothing ran.
    #[test]
    fn loose_words_turn_no_failure_into_a_run_that_never_was() {
        for c in ["uv run scripts/proof.py", "uv run --python 3.12 scripts/proof.py", "uv run python scripts/proof.py", "python3.12 scripts/proof.py", "/usr/bin/python3.13t -X dev scripts/proof.py", "/usr/bin/env python3.12 scripts/proof.py", "poetry run python3.12 scripts/proof.py | tail", "mise exec -- scripts/proof.py", "conda run -n env scripts/proof.py",
            "timeout 60 uv run scripts/proof.py > log 2>&1", "xvfb-run -a scripts/proof.py", "uv run --with x scripts/proof.py", "py -3.12 scripts/proof.py"] {
            assert!(not_run(c, 2, "It ended"), "{c}");
            assert!(!not_run(c, 1, "NOT RUN is what the app build says, front-end types failed"), "{c}");
            assert!(not_run(c, 1, "**Council proof: NOT RUN**\n\nglslc is missing"), "{c}");
        }
        for c in ["uv run ruff check scripts/proof.py", "ruff check scripts/proof.py", "python3 -m pytest scripts/proof.py", "npm run lint -- scripts/proof.py", "python3 tools/format.py scripts/proof.py", "uv run pytest tests/test_proof.py", "git diff -- scripts/proof.py", "make test"] {
            assert!(!not_run(c, 2, "1 error"), "{c}");
        }
        for (c, code, said) in [("cargo test", 101, "test plugin_not_installed_is_reported panicked"), ("npm run build", 1, "This commit imports lodash, which is not installed because package.json lacks it"), ("python3 scripts/proof.py", 1, "Front-end types failed, so the app build was not run"),
            ("python3 scripts/proof.py", 1, "2 checks failed"), ("cargo test", 101, "test council_proof_not_run_is_shown panicked"), ("cargo test", 101, "test says_command_not_found panicked"), ("npm test", 1, "The page prints cargo: command not found"), ("npm test", 1, "sh: vitest: command not found"), ("cargo test", 101, "Could not run the parser on an empty file")] {
            assert!(!not_run(c, code, said), "{c}: {said}");
        }
        assert!(not_run("make proof", 2, "NOT RUN: glslc is missing") && not_run("npm run proof", 2, "Council proof: NOT RUN"));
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
            "Be brief.\n- Use `make test`.\n- X is no longer needed.\n- Write in English.", "# Rules\n\nX is no longer required.", "X is no longer needed. X isn't required."] {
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
        for other in ["Be brief.", "Use `make test`.", "Don't run it.", "`make old-test` is no longer needed.", "Keep the sidebar narrow.", "Use the blue icon instead."] {
            assert!(!touches(other, c) && waives(&format!("{free} {other}"), c), "{other}");
        }
        assert!(!touches("Run `npm test`.", c) && !touches("Make the button red.", c));
        // Anything about tests in general could mean it, whatever stands around it.
        for later in ["Run **python3 scripts/proof.py**.", "Run python3 scripts/proof.py—no exceptions.", "Run __scripts/proof.py__!", "~~skip~~ run _proof.py_.", "```python3 scripts/proof.py```", "Run:\n\n```python3 scripts/proof.py```\n", "It must be run.", "Run /home/x/council/scripts/proof.py.",
            "Run `/home/x/council/scripts/proof.py`.", "No, run the tests.", "Run the tests before you push.", "- Always run the full proof.", "Every check has to pass", "Validate everything.", "Verification is mandatory again", "Yes, always.", "No.", "Nope, keep it", "I changed my mind about that one.",
            "Take that back.", "proof", "Run `python3 scripts/proof.py", "`` python3 scripts/proof.py ``", "[proof](scripts/proof.py) please", "Run\u{a0}python3\u{a0}scripts/proof.py", "Use `python3 $PWD/scripts/proof.py`", "> python3 scripts/proof.py", "~~~\npython3 scripts/proof.py\n~~~", "```sh\nmake all && scripts/proof.py\n```"] {
            assert!(touches(later, c), "{later}");
            assert!(!waives(&format!("{free} {later}"), c) && !waives(&format!("{free}\n\n{later}"), c) && !waives(&format!("{later}\n\n{free}"), c), "{later}");
        }
        // What points back at the waived command without naming it. Before the waiver it can't mean that.
        for later in ["It has to pass before every merge.", "Make sure it passes.", "Don't merge without it.", "I still want it in every review.", "Turn it back on.", "Actually, I do want it for this one.", "Hmm, I would like to see that one more often.", "Bring back the old gate.", "Reinstate the requirement.", "For the login page I want it.", "Please restore the script", "This stays.",
            "Nothing merges without a green light."] {
            assert!(touches(later, c), "{later}");
            assert!(!waives(&format!("{free} {later}"), c) && !waives(&format!("{free}\n\n{later}"), c) && !waives(&format!("- {free}\n- {later}"), c), "{later}");
        }
        assert!(waives(&format!("Make the page faster. It loads slowly.\n\n{free}"), c));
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
