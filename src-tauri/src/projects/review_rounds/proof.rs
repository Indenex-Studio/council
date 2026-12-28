//! Which builds and tests a reviewer has to run itself: the commands the user's instructions and the
//! repository's own rule files name. Pure: no store, no network.

use serde::{Deserialize, Serialize};

/// The files a repository keeps its rules for workers and reviewers in.
pub const RULE_FILES: [&str; 3] = ["AGENTS.md", "CLAUDE.md", "COORDINATION.md"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Required {
    pub command: String,
    /// Where it is asked for.
    pub source: String,
    /// The project's own proof: nothing can stand in for it.
    pub whole: bool,
    /// The commit's own rules no longer ask for it.
    #[serde(default)]
    pub dropped: bool,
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

/// One command of a line: the folder it runs in, from the top of the checkout ("" is the top), and its
/// words without variables and options that change nothing about what is run.
#[derive(Debug, Clone, PartialEq)]
struct Step {
    folder: String,
    words: Vec<String>,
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
    let mut out = vec![];
    for part in line.split("&&") {
        let mut words: Vec<String> = part.split_whitespace().map(|w| w.trim_matches(['"', '\'']).to_string()).collect();
        while words.first().is_some_and(|w| w.split_once('=').is_some_and(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))) {
            words.remove(0);
        }
        match words.first().map(String::as_str) {
            None => continue,
            Some("cd") => {
                // A name with spaces is in quotation marks.
                let to = part[part.find("cd")? + 2..].trim();
                let quoted = to.len() > 1 && to.starts_with(['"', '\'']) && to.ends_with(['"', '\'']);
                if words.len() != 2 && !quoted {
                    return None;
                }
                at = folder(&at, to.trim_matches(['"', '\'']))?;
                continue;
            }
            Some("pushd" | "popd") => return None,
            _ => {}
        }
        if let Some(i) = words.iter().position(|w| w == "--base" || w == "--trace") {
            words.drain(i..(i + 2).min(words.len()));
        }
        words.retain(|w| !matches!(w.as_str(), "--locked" | "--offline" | "--frozen" | "-B"));
        if words.first().is_some_and(|w| w == "python") {
            words[0] = "python3".into();
        }
        out.push(Step { folder: at.clone(), words });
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

/// Whether each part of `ran` was seen to pass in its folder, by the newest run Council made of it.
/// `seen` is the command, its folder and whether it passed, oldest first.
pub fn backed(ran: &str, seen: &[(String, String, bool)]) -> bool {
    let Some(ran) = parts(ran).filter(|p| !p.is_empty()) else { return false };
    let seen: Vec<(Vec<Step>, bool)> = seen.iter().filter_map(|(command, dir, ok)| {
        let at = if dir.is_empty() { String::new() } else { folder("", dir)? };
        Some((steps(command, &at)?.0, *ok))
    }).collect();
    ran.iter().all(|part| seen.iter().rev().find(|(steps, _)| steps.contains(part)).is_some_and(|(_, ok)| *ok))
}

/// Whether a summary says that at least one test passed. "0 passed, 12 skipped" doesn't, and neither
/// does "12 tests, 12 skipped".
pub fn tests_passed(summary: &str) -> bool {
    #[derive(PartialEq, Clone, Copy)]
    enum Word { Number(i64), Pass, Skip, Tests, Of, All, Sign, Stop, Other }
    use Word::*;
    let mut words: Vec<Word> = vec![];
    // "Test Suites: 2 passed" counts files, not tests.
    let of_tests = |part: &&str| !part.split(|c: char| c.is_ascii_digit()).next().is_some_and(|label| label.contains("suites") || label.contains("files"));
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
                "skip" | "skipped" | "skips" | "ignored" | "disabled" | "pending" | "todo" | "todos" | "deselected" | "filtered" | "excluded" | "cancelled" | "canceled"
                    | "fail" | "failed" | "fails" | "failing" | "failure" | "failures" | "error" | "errors" | "errored" => Skip,
                "test" | "tests" | "spec" | "specs" | "case" | "cases" | "example" | "examples" => Tests,
                "of" | "out" => Of,
                "all" | "every" | "each" => All,
                "and" | "but" | "in" => Stop,
                _ => w.parse().map_or(Other, Number),
            });
            if matches!(w.as_str(), "suite" | "suites" | "file" | "files") {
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
    // The number that belongs to the word at `at`: the nearest one before it in the same part, or
    // the one right after it.
    let number = |at: usize| -> Option<i64> {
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
    };
    let of = |kind: Word| (0..words.len()).filter(|i| words[*i] == kind).filter_map(&number).collect::<Vec<i64>>();
    let passed = of(Pass);
    if !passed.is_empty() {
        return passed.iter().any(|n| *n > 0);
    }
    // No number of passed tests: all of them, less those that didn't run or didn't pass.
    if words.windows(2).any(|w| w == [All, Skip]) || words.windows(3).any(|w| w[0] == All && w[2] == Skip) {
        return false;
    }
    let all = of(Tests).into_iter().chain(words.windows(3).filter_map(|w| match w { [Tests, Other, Number(n)] => Some(*n), _ => None }))
        .chain(words.windows(4).filter_map(|w| match w { [Tests, Other, Sign, Number(n)] => Some(*n), _ => None })).max().unwrap_or(0);
    all > of(Skip).into_iter().sum::<i64>()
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
            out.push(Required { command: line, source: source.into(), whole: what == Shows::Whole, dropped: false });
        }
    };
    let mut before = String::new();
    for line in text.lines() {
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
                let refused = ["never", "don't", "do not", "must not", "not run", "avoid", "instead of", "rather than", "no longer"].iter().any(|n| sentence.contains(n));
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
        assert!(runs(both, ui) && runs(both, api) && runs(both, "cd ./api/ && CI=1 npm test") && !runs(both, "npm test"));
        assert!(!runs("cd ui && npm test && cd api && npm test", api), "that is ui/api");
        // A folder nobody can place.
        for odd in ["cd /srv/ui && npm test", "cd ~/ui && npm test", "cd ../ui && npm test", "cd - && npm test", "cd && npm test", "cd $UI && npm test", "pushd ui && npm test", "cd ui extra && npm test", "(cd ui && npm test)"] {
            assert!(!runs(odd, ui) && !runs(odd, "npm test") && !backed(odd, &[("npm test".into(), "ui".into(), true)]), "{odd}");
        }
        assert!(runs("cd 'my app' && npm test", "cd \"my app\" && npm test"));
        let seen = |rows: &[(&str, &str)]| rows.iter().map(|(c, d)| (c.to_string(), d.to_string(), true)).collect::<Vec<_>>();
        assert!(backed(ui, &seen(&[("npm test", "ui")])) && !backed(api, &seen(&[("npm test", "ui"), ("npm test", "")])) && !backed(both, &seen(&[("npm test", "ui")])));
        assert!(backed(both, &seen(&[("npm test", "ui"), ("npm test", "api")])));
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
        let seen = |rows: &[(&str, &str, bool)]| rows.iter().map(|(c, d, ok)| (c.to_string(), d.to_string(), *ok)).collect::<Vec<_>>();
        let ok = seen(&[("cargo test --lib", "src-tauri", false), ("cargo test --lib", "src-tauri", true)]);
        assert!(backed("cd src-tauri && cargo test --lib", &ok) && backed("cd ./src-tauri/ && cargo test --lib", &ok));
        assert!(!backed("cargo test --lib", &ok), "it ran in another folder");
        assert!(!backed("cd other && cargo test --lib", &ok) && !backed("cargo test", &ok) && !backed("cargo test --lib && npm test", &ok) && !backed("cargo test --lib", &[]));
        assert!(!backed("cargo test --lib", &seen(&[("cargo test --lib", "", true), ("cargo test --lib", "", false)])));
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
