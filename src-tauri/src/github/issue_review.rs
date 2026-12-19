//! Normalize gh list flags before approval or any label lookup/creation.
use super::{IssueChange, FORBIDDEN};
use anyhow::{ensure, Context, Result};

fn names(input: &str) -> Result<Vec<String>> {
    // gh accepts CSV. Only accept its unquoted subset, then pass each name
    // separately so the reviewed list is also the one gh will receive.
    ensure!(
        !input.contains('"') && !input.chars().any(char::is_control),
        "Pass unquoted names without control characters"
    );
    input
        .split(',')
        .map(|name| {
            let name = name.trim();
            ensure!(!name.is_empty(), "An empty name is not allowed");
            Ok(name.to_owned())
        })
        .collect()
}

pub(super) fn check_single_label(label: &str) -> Result<()> {
    let parsed = names(label)?;
    ensure!(
        parsed.len() == 1 && parsed[0] == label && !label.starts_with('-'),
        "Expected a single label"
    );
    ensure!(
        !FORBIDDEN.iter().any(|bad| label.eq_ignore_ascii_case(bad)),
        "Council never adds the `{label}` label"
    );
    Ok(())
}

pub(super) fn check_label_args(args: &[String]) -> Result<()> {
    // Only called for issue/PR create and edit. Consume option values as
    // opaque data, including values which themselves look like label flags.
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let value = match arg.as_str() {
            "--" => break,
            "--repo" | "--title" | "--body" | "--head" | "--base" | "--remove-label"
            | "--add-assignee" | "--remove-assignee" | "-R" | "-t" | "-b" => {
                args.next().context("Missing GitHub option value")?;
                continue;
            }
            "--add-label" | "--label" | "-l" => args.next().context("Missing label")?.as_str(),
            _ => {
                let Some(v) = arg
                    .strip_prefix("--add-label=")
                    .or_else(|| arg.strip_prefix("--label="))
                    .or_else(|| arg.strip_prefix("-l="))
                    .or_else(|| arg.strip_prefix("-l"))
                else {
                    continue;
                };
                v
            }
        };
        for label in names(value)? {
            check_single_label(&label)?;
        }
    }
    Ok(())
}

impl IssueChange {
    pub(crate) fn normalized(&self) -> Result<Self> {
        let list = |values: &[String]| -> Result<Vec<String>> {
            let mut out = Vec::new();
            for v in values {
                out.extend(names(v)?);
            }
            Ok(out)
        };
        let add_labels = list(&self.add_labels)?;
        for label in &add_labels {
            check_single_label(label)?;
        }
        Ok(Self {
            add_labels,
            remove_labels: list(&self.remove_labels)?,
            add_assignees: list(&self.add_assignees)?,
            remove_assignees: list(&self.remove_assignees)?,
            ..self.clone()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_lists_cannot_hide_forbidden_labels() {
        for value in [
            "bug,cleared",
            " ClEaReD ,bug",
            "ok, merge ,ok",
            "x,\"cleared\"",
            "bug,\ncleared",
            "bug,,x",
            "--add-label=cleared",
        ] {
            let ch = IssueChange {
                add_labels: vec!["safe".into(), value.into()],
                ..Default::default()
            };
            assert!(ch.normalized().is_err(), "{value}");
            for flag in ["--add-label", "--label", "-l"] {
                assert!(check_label_args(&[flag.into(), value.into()]).is_err());
                assert!(check_label_args(&[format!("{flag}={value}")]).is_err());
            }
        }
        assert!(check_label_args(&["-lbug,cleared".into()]).is_err());
        assert!(check_label_args(&[
            "--body".into(),
            "-lcleared".into(),
            "--title".into(),
            "--label".into()
        ])
        .is_ok());
        assert!(check_label_args(&[
            "--body".into(),
            "--title".into(),
            "--add-label".into(),
            "cleared".into()
        ])
        .is_err());
        let ch = IssueChange {
            add_labels: vec!["bug, art".into()],
            remove_labels: vec!["cleared".into()],
            ..Default::default()
        };
        let ch = ch.normalized().unwrap();
        assert_eq!(ch.add_labels, ["bug", "art"]);
        assert_eq!(ch.remove_labels, ["cleared"]);
    }

    #[test]
    fn review_includes_the_entire_comment_and_following_actions() {
        let comment = format!("{} end of comment", "界".repeat(301));
        let change = IssueChange {
            comment: Some(comment.clone()),
            close: true,
            ..Default::default()
        };
        let description = change.describe(5);
        assert!(description.contains(&comment) && description.ends_with("close it"));
    }
}
