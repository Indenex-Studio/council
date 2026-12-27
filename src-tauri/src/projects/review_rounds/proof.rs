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

/// The words of one command: without `cd ...`, variables and options that change nothing about what
/// is run. None for shell syntax that can hide a failure.
fn words(line: &str) -> Option<Vec<Vec<String>>> {
    if ["|", ";", "`", "$(", ">", "<", "\n"].iter().any(|s| line.contains(s)) || line.replace("&&", "").contains('&') {
        return None;
    }
    Some(line.split("&&").map(|part| {
        let mut out: Vec<String> = part.split_whitespace().map(|w| w.trim_matches(['"', '\'']).to_string()).collect();
        while out.first().is_some_and(|w| w.split_once('=').is_some_and(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))) {
            out.remove(0);
        }
        if let Some(at) = out.iter().position(|w| w == "--base" || w == "--trace") {
            out.drain(at..(at + 2).min(out.len()));
        }
        out.retain(|w| !matches!(w.as_str(), "--locked" | "--offline" | "--frozen" | "-B"));
        if out.first().is_some_and(|w| w == "python") {
            out[0] = "python3".into();
        }
        out
    }).filter(|w| !w.is_empty() && w[0] != "cd").collect())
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
    words(line).unwrap_or_default().iter().map(|w| shows_one(w)).fold(Shows::Nothing, |a, b| if b > a { b } else { a })
}

/// Whether running `ran` runs all of `wanted`. A filter or another option doesn't.
pub fn runs(ran: &str, wanted: &str) -> bool {
    let (Some(ran), Some(wanted)) = (words(ran), words(wanted)) else { return false };
    !wanted.is_empty() && wanted.iter().all(|w| ran.contains(w))
}

/// Whether each part of `ran` was seen to pass, by the newest run Council made of it. `seen` is the
/// command, its folder and whether it passed, oldest first.
pub fn backed(ran: &str, seen: &[(String, String, bool)]) -> bool {
    let folder = ran.split("&&").filter_map(|p| p.trim().strip_prefix("cd ")).last().map(|d| d.trim().trim_matches(['"', '\'', '/']).trim_start_matches("./"));
    let Some(parts) = words(ran).filter(|p| !p.is_empty()) else { return false };
    parts.iter().all(|part| {
        seen.iter().rev().find(|(command, dir, _)| folder.is_none_or(|f| f == dir.trim_matches('/')) && words(command).is_some_and(|w| w.contains(part))).is_some_and(|(_, _, ok)| *ok)
    })
}

/// The builds and tests a text asks for: what it writes as code and doesn't advise against.
pub fn commands(text: &str, source: &str) -> Vec<Required> {
    let mut out: Vec<Required> = vec![];
    let mut fenced = false;
    let mut add = |line: &str| {
        let line = line.trim().trim_start_matches("$ ").split(" #").next().unwrap_or_default().trim();
        // A placeholder is an example, not a command.
        if line.contains(['<', '>', '[', '…', '*']) || line.replace("./...", "").contains("...") {
            return;
        }
        let what = shows(line);
        if what != Shows::Nothing && !out.iter().any(|r| r.command == line) {
            out.push(Required { command: line.into(), source: source.into(), whole: what == Shows::Whole, dropped: false });
        }
    };
    let mut before = String::new();
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            add(line);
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
                    add(part);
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
        assert!(runs("cd src-tauri && cargo test --locked --lib", "cargo test --lib"));
        assert!(runs("COUNCIL_PROOF_CLOUD=1 python3 scripts/proof.py", "python3 scripts/proof.py"));
        for less in ["cargo test --lib one_test", "cargo test", "cargo test --lib || true", "cargo test --lib | tail", "echo cargo test --lib"] {
            assert!(!runs(less, "cargo test --lib"), "{less}");
        }
        assert!(!runs("python3 scripts/proof.py --check", "python3 scripts/proof.py"));
        assert!(!runs("npm test", "npm test && npm run lint") && runs("npm run lint && npm test", "npm test && npm run lint"));
    }

    #[test]
    fn a_claimed_run_needs_a_seen_one() {
        let seen = |rows: &[(&str, &str, bool)]| rows.iter().map(|(c, d, ok)| (c.to_string(), d.to_string(), *ok)).collect::<Vec<_>>();
        let ok = seen(&[("cargo test --lib", "src-tauri", false), ("cargo test --lib", "src-tauri", true)]);
        assert!(backed("cd src-tauri && cargo test --lib", &ok) && backed("cargo test --lib", &ok));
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
