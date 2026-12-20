//! Group chat: the shared transcript each model is sent, trimming, and round limits.
//! The engine that runs turns lives in `chats.rs`.

use crate::store::Message;
use anyhow::{ensure, Context, Result};
use std::path::Path;

// Raw bytes, before provider-specific encoding. Never split a post's images.
const MAX_IMAGES: usize = 10;
const MAX_BYTES: u64 = 20 * 1024 * 1024;

fn image_bytes(data: &Path, ids: &[String]) -> Result<u64> {
    let mut bytes = 0u64;
    for id in ids {
        let (path, _) = crate::visuals::chat_image(data, id).context("Group attachment missing. Paste the image again.")?;
        bytes = bytes.saturating_add(path.metadata()?.len());
    }
    Ok(bytes)
}

pub fn check_post(data: &Path, ids: &[String]) -> Result<()> {
    ensure!(ids.len() <= MAX_IMAGES && image_bytes(data, ids)? <= MAX_BYTES,
        "Group messages can include up to 10 images totaling 20 MiB. Split this message or reduce the images.");
    Ok(())
}

fn bounded(data: &Path, lines: &[Line]) -> Result<(Vec<Line>, usize)> {
    let (mut kept, dropped) = trim(lines, TRANSCRIPT_LIMIT);
    let current = kept.iter().rposition(|line| line.user);
    let (mut count, mut bytes) = (MAX_IMAGES, MAX_BYTES);
    for (index, line) in kept.iter_mut().enumerate().rev() {
        if line.images.is_empty() { continue; }
        let size = if line.images.len() > count { None } else { image_bytes(data, &line.images).ok() };
        if let Some(size) = size.filter(|size| *size <= bytes) {
            count -= line.images.len();
            bytes -= size;
        } else if Some(index) == current {
            anyhow::bail!("The latest group message has missing images or exceeds 10 images / 20 MiB. Resend it with smaller or fewer images.");
        } else {
            // Keep the caption and disclose the omission to both providers.
            line.images.clear();
            line.text.push_str(" [Older images omitted]");
            count = 0;
        }
    }
    Ok((kept, dropped))
}

/// About how much transcript to send each turn.
pub const TRANSCRIPT_LIMIT: usize = 60_000;
pub const MAX_AUTO_ROUNDS: u32 = 5;

/// Auto rounds are always 1..=5; nothing loops without this limit.
pub fn clamp_rounds(n: u32) -> u32 {
    n.clamp(1, MAX_AUTO_ROUNDS)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    user: bool,
    pub speaker: String,
    pub text: String,
    pub images: Vec<String>,
}

/// Messages that belong in the shared transcript: the user's, finished replies, summaries.
pub fn transcript_lines(messages: &[Message]) -> Vec<Line> {
    messages
        .iter()
        .filter(|m| match m.speaker.as_str() {
            "user" => true,
            "seat" | "summary" => m.status == "done" && !m.text.trim().is_empty(),
            _ => false,
        })
        .map(|m| Line {
            user: m.speaker == "user",
            speaker: match m.speaker.as_str() {
                "user" => "User".to_string(),
                "summary" => format!("{} (summary)", m.label),
                _ => m.label.clone(),
            },
            text: m.text.trim().to_string(),
            images: m.images.clone(),
        })
        .collect()
}

fn render(l: &Line) -> String {
    let suffix = if l.images.is_empty() { String::new() } else { format!(" [{} attached image(s), in order]", l.images.len()) };
    format!("[{}]: {}{suffix}\n\n", l.speaker, l.text)
}

/// Drop the oldest lines (keeping the very first one, which frames the discussion) until the rendered
/// transcript fits in `limit` characters. Returns the kept lines and how many were dropped.
pub fn trim(lines: &[Line], limit: usize) -> (Vec<Line>, usize) {
    let size = |ls: &[Line]| ls.iter().map(|l| render(l).chars().count()).sum::<usize>();
    // Protect the latest user input even when several long replies follow.
    // Charge each row once, before cloning any retained attachment lists.
    let current = lines.iter().rposition(|line| line.user);
    let mut total = size(lines);
    let mut dropped = 0;
    let mut kept = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if total > limit && index != 0 && index + 1 != lines.len() && Some(index) != current {
            total -= render(line).chars().count();
            dropped += 1;
        } else {
            kept.push(line.clone());
        }
    }
    // Still too big (a huge single message): shorten the longest from its start.
    while size(&kept) > limit {
        let (i, _) = kept.iter().enumerate().max_by_key(|(_, l)| l.text.chars().count()).expect("non-empty");
        let excess = size(&kept) - limit;
        let chars: Vec<char> = kept[i].text.chars().collect();
        let cut = (excess + 40).min(chars.len());
        kept[i].text = format!("[…trimmed…] {}", chars[cut..].iter().collect::<String>());
        if cut == chars.len() {
            break;
        }
    }
    (kept, dropped)
}

pub fn others_phrase(others: &[String]) -> String {
    match others.len() {
        0 => "nobody else".into(),
        1 => others[0].clone(),
        n => format!("{} and {}", others[..n - 1].join(", "), others[n - 1]),
    }
}

/// The exact turn prompt from the brief, followed by the labelled transcript.
pub fn turn_prompt(data: &Path, me: &str, others: &[String], lines: &[Line]) -> Result<(String, usize, Vec<String>)> {
    let (kept, dropped) = bounded(data, lines)?;
    let mut p = format!(
        "You are \"{me}\" in a group discussion with {} and the user. Here is the conversation so far, each message labelled by speaker. Reply as {me}. Respond to the others' points directly: agree, disagree, correct or build on them. Be concise. Don't repeat what's already been said.\n\n",
        others_phrase(others)
    );
    if dropped > 0 {
        p.push_str(&format!("(The {dropped} oldest messages were left out to keep this short.)\n\n"));
    }
    p.push_str("--- Conversation so far ---\n\n");
    for l in &kept {
        p.push_str(&render(l));
    }
    p.push_str(&format!("--- End of conversation ---\n\nReply now as {me}, without a speaker label."));
    Ok((p, dropped, kept.into_iter().flat_map(|l| l.images).collect()))
}

pub fn summary_prompt(data: &Path, me: &str, lines: &[Line]) -> Result<(String, usize, Vec<String>)> {
    let (kept, dropped) = bounded(data, lines)?;
    let mut p = format!(
        "You are \"{me}\". Summarize the group discussion below for the user. List, in short bullets: the points everyone agrees on; the disagreements (say who holds which view); and any open questions. Don't add new arguments.\n\n--- Conversation ---\n\n"
    );
    for l in &kept {
        p.push_str(&render(l));
    }
    p.push_str("--- End ---");
    Ok((p, dropped, kept.into_iter().flat_map(|l| l.images).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(speaker: &str, label: &str, text: &str, status: &str) -> Message {
        Message {
            id: "x".into(),
            chat_id: "c".into(),
            seat_id: None,
            speaker: speaker.into(),
            label: label.into(),
            text: text.into(),
            status: status.into(),
            elapsed_ms: None,
            error: None,
            exchange: 0,
            created_at: 0,
            images: vec![],
        }
    }
    fn line(s: &str, t: &str) -> Line {
        Line { user: s == "User", speaker: s.into(), text: t.into(), images: vec![] }
    }

    #[test]
    fn rounds_and_summaries_budget_complete_posts_newest_first() {
        let dir = tempfile::tempdir().unwrap();
        let folder = crate::visuals::chat_dir(dir.path());
        std::fs::create_dir(&folder).unwrap();
        let post = |name: &str, count, bytes| {
            let mut row = line("User", name);
            for _ in 0..count {
                let id = uuid::Uuid::new_v4().to_string();
                std::fs::File::create(folder.join(format!("{id}.png"))).unwrap().set_len(bytes).unwrap();
                row.images.push(id);
            }
            row
        };
        let ten = post("current", 10, 1);
        let large = post("current", 2, MAX_BYTES / 2);
        for latest in [ten.clone(), large] {
            let mut history = vec![post("old", 1, 1); 50];
            history.push(latest.clone());
            history.push(line("Claude", "reply"));
            for (body, _, ids) in [
                turn_prompt(dir.path(), "a", &[], &history).unwrap(),
                summary_prompt(dir.path(), "a", &history).unwrap(),
            ] {
                assert_eq!(ids, latest.images);
                assert!(body.contains("Older images omitted"));
                assert!(body.contains("current ["));
            }
        }
        let history = [post("first", 1, 1), ten.clone(), line("Claude", &"x".repeat(90_000))];
        assert_eq!(summary_prompt(dir.path(), "a", &history).unwrap().2, ten.images);
        for oversized in [post("big", 2, MAX_BYTES / 2 + 1), post("many", 11, 1)] {
            assert!(check_post(dir.path(), &oversized.images).is_err());
            let history = [ten.clone(), oversized, line("a", "reply")];
            assert!(turn_prompt(dir.path(), "a", &[], &history).is_err());
            assert!(summary_prompt(dir.path(), "a", &history).is_err());
        }
    }

    #[test]
    fn rounds_are_clamped() {
        assert_eq!(clamp_rounds(0), 1);
        assert_eq!(clamp_rounds(2), 2);
        assert_eq!(clamp_rounds(99), 5);
    }

    #[test]
    fn transcript_skips_failed_and_system() {
        let ms = vec![
            msg("user", "You", "Q?", "done"),
            msg("seat", "Claude", "A", "done"),
            msg("seat", "ChatGPT", "partial", "stopped"),
            msg("seat", "ChatGPT", "", "done"),
            msg("system", "", "Group chat started", "done"),
            msg("summary", "Claude", "S", "done"),
        ];
        assert_eq!(transcript_lines(&ms), vec![line("User", "Q?"), line("Claude", "A"), line("Claude (summary)", "S")]);
    }

    #[test]
    fn trimming_keeps_first_and_newest() {
        let mut ls = vec![line("User", "first question")];
        for i in 0..100 {
            ls.push(line("Claude", &format!("{i} {}", "x".repeat(1000))));
        }
        let (kept, dropped) = trim(&ls, TRANSCRIPT_LIMIT);
        assert!(dropped > 0);
        assert_eq!(kept[0].text, "first question");
        assert!(kept.last().unwrap().text.starts_with("99 "));
        let total: usize = kept.iter().map(|l| render(l).chars().count()).sum();
        assert!(total <= TRANSCRIPT_LIMIT, "{total}");
        assert_eq!(kept.len() + dropped, ls.len());
    }

    #[test]
    fn huge_single_message_is_shortened() {
        let ls = vec![line("User", "q"), line("Claude", &"y".repeat(100_000))];
        let (kept, dropped) = trim(&ls, TRANSCRIPT_LIMIT);
        assert_eq!(dropped, 0);
        let total: usize = kept.iter().map(|l| render(l).chars().count()).sum();
        assert!(total <= TRANSCRIPT_LIMIT);
        assert!(kept[1].text.starts_with("[…trimmed…]"));
    }

    #[test]
    fn small_transcripts_are_untouched() {
        let ls = vec![line("User", "q"), line("Claude", "a")];
        assert_eq!(trim(&ls, TRANSCRIPT_LIMIT), (ls.clone(), 0));
    }

    #[test]
    fn prompt_has_the_brief_wording() {
        let (p, dropped, _) = turn_prompt(Path::new("."), "Claude", &["ChatGPT".into(), "Claude 2".into()], &[line("User", "Tabs or spaces?"), line("ChatGPT", "Spaces.")]).unwrap();
        assert_eq!(dropped, 0);
        assert!(p.starts_with("You are \"Claude\" in a group discussion with ChatGPT and Claude 2 and the user."));
        assert!(p.contains("Reply as Claude. Respond to the others' points directly: agree, disagree, correct or build on them. Be concise. Don't repeat what's already been said."));
        assert!(p.contains("[User]: Tabs or spaces?\n\n[ChatGPT]: Spaces.\n\n"));
        assert_eq!(others_phrase(&["A".into(), "B".into(), "C".into()]), "A, B and C");
    }
}
