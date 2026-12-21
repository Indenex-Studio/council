//! Which verification commands Council runs for a session, and in which lane.
//!
//! A command is a plain argument list: no shell, no pipes, no redirects, no
//! variables. Only a fixed vocabulary of build, test and lint commands is
//! accepted, and each one must also be something the user already allows
//! workers to run (Settings → allowed commands), unless the user approves
//! everything ("Everything" mode). Unknown commands are refused, never guessed.

use anyhow::{bail, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Lane {
    /// Formatters, linters and script checks: several run at once.
    Light,
    /// Compilers and test builds: one at a time on this computer.
    Heavy,
}

impl Lane {
    pub fn as_str(self) -> &'static str {
        match self {
            Lane::Light => "light",
            Lane::Heavy => "heavy",
        }
    }
}

/// Split a command line into words. Single and double quotes group words;
/// anything a shell would interpret is refused.
pub fn parse(line: &str) -> Result<Vec<String>> {
    let mut words = vec![];
    let mut cur = String::new();
    let mut in_word = false;
    let mut quote: Option<char> = None;
    for c in line.trim().chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => cur.push(c),
            None => match c {
                '\'' | '"' => {
                    quote = Some(c);
                    in_word = true;
                }
                c if c.is_whitespace() => {
                    if c == '\n' || c == '\r' {
                        bail!("Give one command on one line");
                    }
                    if in_word {
                        words.push(std::mem::take(&mut cur));
                        in_word = false;
                    }
                }
                ';' | '|' | '&' | '$' | '`' | '<' | '>' | '(' | ')' | '\\' | '*' | '?' | '~' | '{' | '}' | '#' => {
                    bail!("Give a plain command: no shell syntax such as `{c}` (Council runs it without a shell)")
                }
                c => {
                    cur.push(c);
                    in_word = true;
                }
            },
        }
    }
    if quote.is_some() {
        bail!("Unclosed quote in the command");
    }
    if in_word {
        words.push(cur);
    }
    if words.is_empty() {
        bail!("`command` is empty");
    }
    if words.iter().any(|w| w.chars().any(|c| c.is_control())) {
        bail!("The command has control characters");
    }
    Ok(words)
}

/// Options that would point a build outside the checkout or reconfigure the toolchain.
fn escapes(arg: &str) -> bool {
    const REFUSED: [&str; 9] = [
        "--manifest-path",
        "--target-dir",
        "--config",
        "--out-dir",
        "--artifact-dir",
        "-Z",
        "--prefix",
        "--rootdir",
        "--basetemp",
    ];
    REFUSED.iter().any(|r| arg == *r || arg.starts_with(&format!("{r}=")) || (r.len() == 2 && arg.starts_with(r)))
        || runs_other_programs(arg)
        || arg.starts_with('/')
        || arg.split(['/', '=']).any(|part| part == "..")
        // A path given as an option's value: `--start-directory=/x`, `-s/x`, `-t=/x`.
        || arg.split_once('=').is_some_and(|(_, v)| v.starts_with(['/', '~']))
        || (arg.starts_with('-') && !arg.starts_with("--") && arg.get(2..).is_some_and(|v| v.starts_with(['/', '~'])))
}

/// Runner options that hand the build or its tests to a program named on the command line
/// (`go test -exec`, `-toolexec`, `-vettool`, npm's `--script-shell`), in any of the spellings the
/// tools accept: one or two dashes, with the value after `=` or as the next word.
fn runs_other_programs(arg: &str) -> bool {
    const REFUSED: [&str; 8] = ["exec", "toolexec", "vettool", "overlay", "modfile", "pkgdir", "script-shell", "node-options"];
    let Some(flag) = arg.strip_prefix("--").or_else(|| arg.strip_prefix('-')) else {
        return false;
    };
    let name = flag.split('=').next().unwrap_or_default();
    REFUSED.contains(&name)
}

fn script_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '_' | '-' | '.'))
}

/// The lane for a command in the vocabulary, or why it isn't one.
pub fn classify(argv: &[String]) -> Result<Lane> {
    let words: Vec<&str> = argv.iter().map(String::as_str).collect();
    if let Some(bad) = words.iter().skip(1).find(|w| escapes(w)) {
        bail!("`{bad}` isn't allowed here: verification stays inside the checkout and uses Council's build folders");
    }
    match words.as_slice() {
        ["cargo", "fmt", rest @ ..] if rest.contains(&"--check") => Ok(Lane::Light),
        ["cargo", "fmt", ..] => bail!("Only `cargo fmt --check` verifies; formatting changes files"),
        ["cargo", "build" | "check" | "test" | "clippy" | "doc", ..] => {
            if words.contains(&"--fix") {
                bail!("`--fix` changes files; verification only checks");
            }
            Ok(Lane::Heavy)
        }
        ["cargo", "nextest", "run", ..] => Ok(Lane::Heavy),
        ["npm" | "pnpm" | "yarn", "test", ..] => Ok(Lane::Light),
        ["npm" | "pnpm", "run" | "run-script", script, ..] | ["yarn", "run", script, ..] if script_name(script) => {
            // A bundle build compiles everything; treat it like a compiler.
            Ok(if script.contains("build") || script.contains("tauri") { Lane::Heavy } else { Lane::Light })
        }
        ["pytest", ..] => Ok(Lane::Light),
        ["python" | "python3", ..] => python(&words[1..]),
        ["go", "test" | "build" | "vet", ..] => Ok(Lane::Heavy),
        [prog, ..] => bail!(
            "Council doesn't run `{prog}` as verification. Supported: cargo build/check/test/clippy/doc/nextest, cargo fmt --check, npm/pnpm/yarn test or run <script>, pytest, python3 -m unittest, python3 <script>.py, go test/build/vet"
        ),
        [] => bail!("`command` is empty"),
    }
}

/// `python3 [-B -u -I -E -s -O] -m pytest|unittest …` (light) or `python3 [options] <script>.py …`, a
/// script in the checkout (heavy: such scripts often build). Never `-c` code or other modules.
fn python(args: &[&str]) -> Result<Lane> {
    let start = args.iter().position(|a| !matches!(*a, "-B" | "-u" | "-I" | "-E" | "-s" | "-O" | "-OO" | "-b")).unwrap_or(args.len());
    match &args[start..] {
        ["-m", "pytest" | "unittest", ..] => Ok(Lane::Light),
        [script, ..] if !script.starts_with('-') && script.ends_with(".py") && script.len() <= 256 => Ok(Lane::Heavy),
        _ => bail!("Council runs Python as `python3 -m pytest`, `python3 -m unittest` or `python3 <script>.py` from the checkout, nothing else"),
    }
}

/// Whether the user lets workers run this command: Everything mode, or an
/// allowed-command entry that is a whole-word prefix (as `Bash(cargo test:*)`).
pub fn permitted(argv: &[String], allowlist: &[String], auto_approve: &str) -> bool {
    if auto_approve == "all" {
        return true;
    }
    allowlist.iter().any(|entry| {
        let want: Vec<&str> = entry.split_whitespace().collect();
        !want.is_empty() && want.len() <= argv.len() && want.iter().zip(argv).all(|(a, b)| *a == b)
    })
}

/// The version command whose output identifies the toolchain for this command.
pub fn toolchain_probe(argv: &[String]) -> Option<(&'static str, &'static [&'static str])> {
    match argv.first().map(String::as_str)? {
        "cargo" => Some(("rustc", &["-vV"])),
        "npm" | "pnpm" | "yarn" => Some(("node", &["--version"])),
        "pytest" | "python" | "python3" => Some(("python3", &["--version"])),
        "go" => Some(("go", &["version"])),
        _ => None,
    }
}
