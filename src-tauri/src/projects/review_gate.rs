//! What a reviewer's request to run something gets, whatever `auto_approve` says (Everything included).
//!
//! Reviews stay read-only in the user's checkout. Builds and tests go through Council's `verify` tool,
//! which runs the pinned commit in Council's own clean checkout, so the reviewer is told to use it
//! instead. Requests that plainly change files, Git state or the system are refused. Read-only commands
//! run. Anything else waits for the user: never approved on their behalf, and never silently denied, so
//! an explicit approval from the user is honored.

use super::routine;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Gate {
    /// Only reads: allowed without asking. The command as Council read it.
    Allow(String),
    /// Declined at once, with this note for the reviewer.
    Refuse(String),
    /// The user decides on the approval card.
    Ask,
}

const EDITS: &str = "Reviews are read-only: Council refuses file edits in a review. Report what must change instead.";

/// Tools that only ever change files.
const EDIT_TOOLS: &[&str] = &["Edit", "Write", "MultiEdit", "NotebookEdit", "fileChange", "file_change", "applyPatch", "apply_patch"];

pub fn decide(tool: &str, input: &Value) -> Gate {
    if EDIT_TOOLS.contains(&tool) {
        return Gate::Refuse(EDITS.into());
    }
    if tool == "permissions" || (matches!(tool, "Bash" | "commandExecution") && routine::asks_for_more(input)) {
        return Gate::Refuse(
            "Reviews don't get wider file or network access. Read GitHub with Council's github_* tools, and build or test with Council's `verify` tool.".into(),
        );
    }
    if !matches!(tool, "Bash" | "commandExecution") {
        return Gate::Ask;
    }
    // Input to a terminal the user already let it start: the user decides.
    if routine::typed(input) {
        return Gate::Ask;
    }
    let Some(raw) = input["command"].as_str() else {
        return Gate::Ask;
    };
    let cmd = routine::unwrap_shell(raw);
    // Reads run only if the stricter review check finds nothing that writes: the read-only list was
    // made for "Approve by itself: reads", and a review must never write.
    let unchanged = changes(&cmd).is_none() && !uses_unsure_reader(&cmd);
    if let Some(c) = routine::read_only(tool, input).filter(|_| unchanged) {
        return Gate::Allow(c);
    }
    if let Some(c) = git_elsewhere_reads(tool, &cmd).filter(|_| unchanged) {
        return Gate::Allow(c);
    }
    if let Some((check, dir)) = verifiable(&cmd) {
        let dir = dir.map(|d| format!(", dir \"{d}\"")).unwrap_or_default();
        return Gate::Refuse(format!(
            "Reviews don't build or test in the user's checkout. Call Council's `verify` tool with command \"{check}\"{dir} and commit set to the full SHA you are reviewing: \
             it runs in Council's own clean checkout of that commit, needs no approval, and reuses a passing result for the same tree."
        ));
    }
    if let Some(what) = changes(&cmd) {
        return Gate::Refuse(format!(
            "Reviews are read-only: Council refuses {what} in a review, because it can change the user's checkout. \
             Inspect with read-only commands, and build or test the reviewed commit with Council's `verify` tool."
        ));
    }
    Gate::Ask
}

/// Shell words that only group or start commands.
const KEYWORDS: &[&str] = &["if", "then", "elif", "else", "fi", "do", "done", "while", "until", "!", "{", "}", "time"];

/// One simple command without its leading keywords and `VAR=value` assignments.
fn command_words(words: &[String]) -> &[String] {
    let start = words.iter().position(|w| !KEYWORDS.contains(&w.as_str()) && !routine::is_assignment(w)).unwrap_or(words.len());
    &words[start..]
}

fn program(w: &str) -> &str {
    w.rsplit('/').next().unwrap_or(w)
}

/// A build, test or lint `verify` runs, perhaps after `cd <dir>` and piped into a read-only filter
/// (`cargo test 2>&1 | tail -50`): the command for `verify`, and the folder.
fn verifiable(cmd: &str) -> Option<(String, Option<String>)> {
    if cmd.contains("$(") || cmd.contains('`') || cmd.contains("<(") || cmd.contains(">(") || cmd.contains("<<") {
        return None;
    }
    let mut dir: Option<String> = None;
    let mut check: Option<Vec<String>> = None;
    for words in routine::split_unquoted(cmd)? {
        let words = without_harmless_redirects(words);
        let words = command_words(&words);
        let Some(first) = words.first() else { continue };
        if check.is_none() && first == "cd" && words.len() == 2 && !words[1].starts_with(['/', '~', '-']) && !words[1].split('/').any(|p| p == "..") {
            dir = Some(match dir {
                Some(d) => format!("{d}/{}", words[1]),
                None => words[1].clone(),
            });
            continue;
        }
        if check.is_none() && crate::verify::command::classify(words).is_ok() {
            check = Some(words.to_vec());
            continue;
        }
        let args: Vec<&str> = words[1..].iter().map(String::as_str).collect();
        if check.is_some() && routine::only_reads(program(first), &args) {
            continue;
        }
        return None;
    }
    let check = check?;
    let quoted: Vec<String> = check.iter().map(|w| if w.contains(char::is_whitespace) { format!("'{w}'") } else { w.clone() }).collect();
    Some((quoted.join(" "), dir.filter(|d| d != ".")))
}

/// Drop redirects between descriptors and to /dev/null (`2>&1`, `>/dev/null`), however the words split.
fn without_harmless_redirects(words: Vec<String>) -> Vec<String> {
    let descriptor = |w: &str| {
        let w = w.trim_start_matches(|c: char| c.is_ascii_digit());
        w.starts_with('>') && w.trim_start_matches('>').trim_start_matches('&').chars().all(|c| c.is_ascii_digit()) || w.starts_with('&') && w[1..].chars().all(|c| c.is_ascii_digit()) && w.len() > 1
    };
    let mut out = vec![];
    let mut it = words.into_iter().peekable();
    while let Some(w) = it.next() {
        if w.trim_start_matches(|c: char| c.is_ascii_digit()).trim_start_matches('>') == "/dev/null" && w.contains('>') {
            continue;
        }
        if descriptor(&w) {
            if w.ends_with('>') && it.peek().is_some_and(|n| n == "/dev/null") {
                it.next();
            }
            continue;
        }
        out.push(w);
    }
    out
}

/// `git -C <dir> <read-only subcommand>`: Council's read-only check, on the same command without `-C`.
fn git_elsewhere_reads(tool: &str, cmd: &str) -> Option<String> {
    let parts = routine::split_unquoted(cmd)?;
    let [words] = parts.as_slice() else { return None };
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let ["git", "-C", dir, rest @ ..] = words.as_slice() else { return None };
    if dir.contains(['$', '`', '\\']) || rest.is_empty() {
        return None;
    }
    let quote = |w: &str| format!("'{}'", w.replace('\'', ""));
    let plain = format!("git {}", rest.iter().map(|w| quote(w)).collect::<Vec<_>>().join(" "));
    let dir = *dir;
    routine::read_only(tool, &serde_json::json!({ "command": plain }))?;
    routine::read_only(tool, &serde_json::json!({ "command": format!("ls {}", quote(dir)) }))?;
    Some(cmd.to_string())
}

/// On the read-only list, but with options or file names that write, delete or run something
/// (`ffprobe -report`, ImageMagick's `ephemeral:` and `|cmd`), or that set the clock: a review asks.
const UNSURE_READERS: &[&str] = &["identify", "ffprobe", "gltf-validator", "date", "hostname", "magick", "convert"];

fn uses_unsure_reader(c: &str) -> bool {
    routine::split_unquoted(c).is_none_or(|parts| {
        parts.iter().any(|w| command_words(w).first().is_some_and(|p| UNSURE_READERS.contains(&program(p))))
    })
}

/// An unquoted `&` that isn't `&&` or part of a redirect (`2>&1`, `>&2`, `&>`): a command sent to the
/// background, which can hide a second command after it.
fn backgrounds(c: &str) -> bool {
    let chars: Vec<char> = c.chars().collect();
    let mut quote: Option<char> = None;
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => {}
            None if ch == '\'' || ch == '"' => quote = Some(ch),
            None if ch == '&' => {
                if chars.get(i + 1) == Some(&'&') {
                    i += 2;
                    continue;
                }
                let redirect = i > 0 && chars[i - 1] == '>' || chars.get(i + 1) == Some(&'>');
                if !redirect {
                    return true;
                }
            }
            None => {}
        }
        i += 1;
    }
    false
}

/// Programs that change files, the system or other processes whatever their arguments, or run other
/// commands Council doesn't look through.
const CHANGERS: &[&str] = &[
    "rm", "rmdir", "unlink", "shred", "truncate", "dd", "mkfs", "wipefs", "srm", "mv", "cp", "ln", "chmod", "chown", "chgrp", "touch",
    "mkdir", "tee", "install", "patch", "rsync", "curl", "wget", "scp", "sudo", "su", "doas", "pkexec", "kill", "pkill", "killall",
    "systemctl", "service", "launchctl", "crontab", "mount", "umount", "reboot", "shutdown", "poweroff", "xargs", "eval", "exec", "source",
    ".", "env", "nohup", "setsid", "timeout", "nice", "parallel", "command", "builtin", "busybox", "toybox", "zsh", "fish", "dash", "ksh",
    "csh", "tcsh",
];

/// What in this command plainly changes the checkout, Git state or the system, if anything.
pub fn changes(cmd: &str) -> Option<String> {
    let c = cmd.trim();
    if c.contains("$(") || c.contains('`') || c.contains("<(") || c.contains(">(") || c.contains("<<") {
        return Some("a command it can't read (substitution or a here-doc)".into());
    }
    for (i, _) in c.match_indices('>') {
        let rest = c[i + 1..].trim_start_matches('>').trim_start();
        if !(rest.starts_with("/dev/null") || super::routine::to_descriptor(rest)) {
            return Some("writing a file with a redirect".into());
        }
    }
    if backgrounds(c) {
        return Some("running a command in the background (`&`)".into());
    }
    let Some(parts) = routine::split_unquoted(c) else {
        return Some("a command it can't read".into());
    };
    for words in &parts {
        let words = command_words(words);
        let Some(first) = words.first() else { continue };
        let prog = program(first);
        let args: Vec<&str> = words[1..].iter().map(String::as_str).collect();
        if let Some(what) = changer(prog, &args) {
            return Some(what);
        }
    }
    None
}

fn changer(prog: &str, args: &[&str]) -> Option<String> {
    let a1 = args.first().copied().unwrap_or("");
    let any = |xs: &[&str]| args.iter().any(|a| xs.contains(a));
    let named = |s: String| Some(format!("`{s}`"));
    match prog {
        p if CHANGERS.contains(&p) => named(p.to_string()),
        "sed" | "gsed" if routine::joined(args, "i") || args.iter().any(|a| a.starts_with("--in-place")) => named(format!("{prog} -i")),
        "perl" if routine::joined(args, "i") => named("perl -i".into()),
        "awk" | "gawk" if args.iter().any(|a| a.starts_with("-i") || a.starts_with("--include")) => named(format!("{prog} -i")),
        "sort" if routine::joined(args, "o") || args.iter().any(|a| a.starts_with("--o")) => named("sort -o".into()),
        // Write to their second file, or with an option.
        "uniq" | "xxd" if args.iter().filter(|a| !a.starts_with('-')).count() >= 2 => named(format!("{prog} <in> <out>")),
        "tree" if routine::joined(args, "o") => named("tree -o".into()),
        "file" if routine::joined(args, "C") || args.iter().any(|a| a.starts_with("--comp")) => named("file -C".into()),
        "git" => {
            // `git -C <dir>` and `--no-pager` don't change what the subcommand does; `-c` can.
            let mut rest = args;
            loop {
                match rest {
                    ["-C", _, more @ ..] => rest = more,
                    ["--no-pager", more @ ..] => rest = more,
                    [c, ..] if c.starts_with("-c") || c.starts_with("--config-env") || c.starts_with("--exec-path") || c.starts_with("--git-dir") || c.starts_with("--work-tree") => {
                        return named(format!("git {c}"));
                    }
                    _ => break,
                }
            }
            let sub = rest.first().copied().unwrap_or("");
            // `git branch <name>` creates one; a review only lists them.
            let creates_branch = sub == "branch" && rest[1..].iter().any(|a| !a.starts_with('-') && !rest.contains(&"--contains") && !rest.contains(&"--merged"));
            (creates_branch || !routine::only_reads("git", rest)).then(|| format!("`git {sub}`"))
        }
        "find" | "fd" | "fdfind" if routine::bad_subcommand(prog, args) => named(format!("{prog} {}", args.iter().find(|a| routine::FIND_ACTS.contains(a) || a.starts_with("-x") || a.starts_with("-X") || a.starts_with("--exec")).copied().unwrap_or("-exec"))),
        "cargo" if matches!(a1, "clean" | "install" | "uninstall" | "add" | "remove" | "rm" | "update" | "fix" | "publish" | "yank" | "login" | "owner" | "vendor" | "generate-lockfile")
            || (a1 == "fmt" && !any(&["--check"]))
            || any(&["--fix"]) => named(format!("cargo {a1}")),
        "npm" | "pnpm" | "yarn" | "bun"
            if (prog == "yarn" && args.is_empty())
                || matches!(a1, "install" | "i" | "ci" | "add" | "remove" | "uninstall" | "rm" | "un" | "update" | "up" | "upgrade" | "link" | "unlink" | "publish" | "prune" | "dedupe" | "version" | "exec" | "x" | "dlx" | "create" | "init")
                || (a1 == "audit" && any(&["fix"])) => named(format!("{prog} {a1}").trim().to_string()),
        "pip" | "pip3" if routine::bad_subcommand(prog, args) => named(format!("{prog} {a1}")),
        "uv" if matches!(a1, "add" | "remove" | "sync" | "lock" | "pip" | "tool" | "venv" | "self" | "cache") => named(format!("uv {a1}")),
        "go" if matches!(a1, "get" | "install" | "mod" | "clean" | "generate" | "work") => named(format!("go {a1}")),
        "brew" | "apt" | "apt-get" | "dnf" | "yum" | "pacman" | "gem" | "conda" | "mamba" | "pipx" | "docker" | "podman" => named(prog.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn bash(c: &str) -> Gate {
        decide("Bash", &json!({ "command": c }))
    }

    fn refused(g: &Gate) -> bool {
        matches!(g, Gate::Refuse(_))
    }

    #[test]
    fn reading_runs_without_asking() {
        for c in [
            "git diff main...abc", "git show abc", "cat src/lib.rs", "rg verify src", "ls -la", "git -C /repo diff main...abc",
            "git -C /repo show abc --stat", "git log 2>&1", "git branch -a", "git branch --contains abc", "uniq -c x", "sort x",
        ] {
            assert!(matches!(bash(c), Gate::Allow(_)), "{c}");
        }
    }

    #[test]
    fn builds_and_tests_point_at_verify() {
        for (c, want, dir) in [
            ("cargo test --lib", "cargo test --lib", None),
            ("cd src-tauri && cargo test --lib", "cargo test --lib", Some("src-tauri")),
            ("cd src-tauri && cargo test --lib 2>&1 | tail -50", "cargo test --lib", Some("src-tauri")),
            ("python3 -m pytest tests/test_cache.py -q", "python3 -m pytest tests/test_cache.py -q", None),
            ("python3 -B scripts/orchestration-offline.py", "python3 -B scripts/orchestration-offline.py", None),
            ("python3 -m unittest discover -s tests", "python3 -m unittest discover -s tests", None),
            ("npm test", "npm test", None),
            ("RUST_BACKTRACE=1 cargo test cache", "cargo test cache", None),
        ] {
            let Gate::Refuse(note) = bash(c) else { panic!("{c}: {:?}", bash(c)) };
            assert!(note.contains("`verify`") && note.contains(&format!("command \"{want}\"")), "{c}: {note}");
            assert_eq!(note.contains(", dir \""), dir.is_some(), "{c}: {note}");
            if let Some(d) = dir {
                assert!(note.contains(&format!("dir \"{d}\"")), "{note}");
            }
        }
        // Codex wraps its commands in a shell.
        let g = decide("commandExecution", &json!({"command": "/bin/bash -lc 'cargo test --lib'"}));
        assert!(matches!(&g, Gate::Refuse(n) if n.contains("command \"cargo test --lib\"")), "{g:?}");
    }

    #[test]
    fn changing_the_checkout_is_refused_whatever_else_runs() {
        for c in [
            "rm -rf target",
            "rm src/lib.rs",
            "sed -i 's/a/b/' src/lib.rs",
            "sed -ni 's/a/b/p' x",
            "perl -pi -e 's/a/b/' x",
            "git commit -am wip",
            "git -C /repo commit -m x",
            "git -C /repo diff --output=x",
            "git add .",
            "git checkout -- .",
            "git reset --hard",
            "git stash",
            "git -c core.pager=sh log",
            "git fetch origin",
            "echo x > src/lib.rs",
            "python3 -c 'print(1)' > out.txt",
            "touch x",
            "mv a b",
            "find . -name '*.pyc' -delete",
            "cargo fmt",
            "cargo clippy --fix",
            "npm install",
            "yarn",
            "pip install -e .",
            "python3 -m pytest; rm -rf build",
            "echo $(rm x)",
            "xargs rm < list",
            "cd src && git commit -m x",
            "env FOO=1 python3 x.py",
            "ls x2 & rm -rf src",
            "echo hi 2 & git commit -am x",
            "git -C /repo diff 2 & rm -rf src",
            "ls x2 & python3 -c 1",
            "cat x & ls",
            "git branch evil",
            "git -C /repo branch evil abc",
            "uniq a.txt src/lib.rs",
            "xxd src/lib.rs out.bin",
            "tree -o out.txt",
            "file -C -m src/x",
            "command rm -rf src",
            "busybox rm x",
            "zsh -c 'rm x'",
            "gawk -i inplace '{print}' x",
            "sort -o x y",
            "cat x >& src/lib.rs",
            "cat x >&out.txt",
        ] {
            assert!(refused(&bash(c)), "{c}: {:?}", bash(c));
            if let Gate::Refuse(n) = bash(c) {
                assert!(!n.contains("command \""), "{c} must not be sent to verify: {n}");
            }
        }
        for tool in ["Edit", "Write", "NotebookEdit", "fileChange"] {
            assert_eq!(decide(tool, &json!({"file_path": "x"})), Gate::Refuse(EDITS.into()), "{tool}");
        }
        assert!(refused(&decide("commandExecution", &json!({"command": "ls", "additionalPermissions": {"fileSystem": {"write": ["/"]}}}))));
        assert!(refused(&decide("permissions", &json!({}))));
    }

    #[test]
    fn everything_else_waits_for_the_user() {
        for c in [
            "python3 -c 'import json; print(1)'",
            "node scripts/check.mjs",
            "make check",
            "ffprobe -report a.mp4",
            "identify ephemeral:src/x.png",
            "date -s 2020-01-01",
        ] {
            assert_eq!(bash(c), Gate::Ask, "{c}");
        }
        assert_eq!(decide("mcpToolCall", &json!({})), Gate::Ask);
        assert_eq!(decide("WebFetch", &json!({"url": "https://example.org"})), Gate::Ask);
        assert_eq!(decide("commandExecution", &json!({"kind": "writeStdin", "command": "q"})), Gate::Ask);
    }
}
