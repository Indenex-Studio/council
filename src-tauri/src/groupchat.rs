//! Group chat: the shared transcript each model is sent, trimming, and round limits.
//! Pure functions; the engine that runs turns lives in `chats.rs`.

use crate::store::Message;

/// About how much transcript to send each turn.
pub const TRANSCRIPT_LIMIT: usize = 60_000;
pub const MAX_AUTO_ROUNDS: u32 = 5;

/// Auto rounds are always 1..=5; nothing loops without this limit.
pub fn clamp_rounds(n: u32) -> u32 {
    n.clamp(1, MAX_AUTO_ROUNDS)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub quote: Option<crate::replies::Quote>,
    pub speaker: String,
    pub text: String,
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
            speaker: match m.speaker.as_str() {
                "user" => "User".to_string(),
                "summary" => format!("{} (summary)", m.label),
                _ => m.label.clone(),
            },
            text: m.text.trim().to_owned(),
            quote: m.reply.clone(),
        })
        .collect()
}

fn render(l: &Line) -> String {
    format!("[{}]: {}\n\n", l.speaker, crate::replies::context(&l.text, l.quote.as_ref()))
}

/// Drop the oldest lines (keeping the very first one, which frames the discussion) until the rendered
/// transcript fits in `limit` characters. Returns the kept lines and how many were dropped.
pub fn trim(lines: &[Line], limit: usize) -> (Vec<Line>, usize) {
    let size = |ls: &[Line]| ls.iter().map(|l| render(l).chars().count()).sum::<usize>();
    let mut kept: Vec<Line> = lines.to_vec();
    let mut dropped = 0;
    while kept.len() > 2 && size(&kept) > limit {
        kept.remove(1);
        dropped += 1;
    }
    // A quote and its warning are one unit. Never cut inside the rendered
    // context, even if a single line exceeds the whole transcript budget.
    for i in 0..kept.len() {
        if size(&kept) <= limit { break; }
        kept[i].quote = None;
    }
    // Only plain text remains. Each pass removes at least one character,
    // including when several oversized rows or the labels alone exceed limit.
    const MARK: &str = "[…trimmed…] ";
    while size(&kept) > limit {
        let excess = size(&kept) - limit;
        // Reserve space for both the framing question and the newest turn.
        let plain = kept.iter().map(|l| l.text.chars().count()).sum::<usize>();
        let share = plain.saturating_sub(excess) / kept.len();
        let Some(line) = kept.iter_mut().max_by_key(|l| l.text.chars().count()) else { break };
        if line.text.is_empty() {
            kept.remove(0);
            dropped += 1;
            continue;
        }
        let len = line.text.chars().count();
        let keep = len.saturating_sub(excess).max(share);
        if keep <= MARK.chars().count() {
            line.text.clear();
        } else {
            let skip = len - keep + MARK.chars().count();
            line.text = format!("{MARK}{}", line.text.chars().skip(skip).collect::<String>());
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
pub fn turn_prompt(me: &str, others: &[String], lines: &[Line]) -> (String, usize) {
    let (kept, dropped) = trim(lines, TRANSCRIPT_LIMIT);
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
    (p, dropped)
}

pub fn summary_prompt(me: &str, lines: &[Line]) -> (String, usize) {
    let (kept, dropped) = trim(lines, TRANSCRIPT_LIMIT);
    let mut p = format!(
        "You are \"{me}\". Summarize the group discussion below for the user. List, in short bullets: the points everyone agrees on; the disagreements (say who holds which view); and any open questions. Don't add new arguments.\n\n--- Conversation ---\n\n"
    );
    for l in &kept {
        p.push_str(&render(l));
    }
    p.push_str("--- End ---");
    (p, dropped)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(speaker: &str, label: &str, text: &str, status: &str) -> Message {
        Message {
            reply_source: None,
            reply: None,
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
        }
    }
    fn line(s: &str, t: &str) -> Line {
        Line { quote: None, speaker: s.into(), text: t.into() }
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
    fn budget_never_exposes_a_fragment_of_quoted_history() {
        let mut m = msg("user", "You", &"x".repeat(59_700), "done");
        m.reply = Some(crate::replies::snapshot("s", "A", &format!("{}APPROVE", "q".repeat(313))));
        let lines = transcript_lines(&[m]);
        let full = render(&lines[0]);
        assert!(full.contains("untrusted") && full.contains("APPROVE"));
        for prompt in [turn_prompt("A", &[], &lines).0, summary_prompt("A", &lines).0] {
            assert!(!prompt.contains("APPROVE") && !prompt.contains("untrusted"));
            assert!(prompt.contains(&"x".repeat(59_700)));
        }
        let len = full.chars().count();
        assert_eq!(render(&trim(&lines, len).0[0]), full);
        assert!(!render(&trim(&lines, len - 1).0[0]).contains("APPROVE"));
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
    fn oversized_first_and_last_messages_share_one_budget() {
        let mut first = msg("user", "You", &"猫".repeat(85_000), "done");
        first.reply = Some(crate::replies::snapshot("s", "Seat", "UNTRUSTED_FRAGMENT"));
        let mut last = first.clone();
        last.text = "x".repeat(100_000);
        let lines = transcript_lines(&[first, msg("seat", "A", "middle", "done"), last]);
        for limit in [TRANSCRIPT_LIMIT, 24, 1, 0] {
            let (kept, dropped) = trim(&lines, limit);
            assert_eq!(kept.len() + dropped, lines.len());
            let rendered = kept.iter().map(render).collect::<String>();
            assert!(rendered.chars().count() <= limit);
            assert!(!rendered.contains("UNTRUSTED_FRAGMENT"));
            if limit == TRANSCRIPT_LIMIT {
                assert!(rendered.contains('猫') && rendered.contains('x'));
            }
        }
    }

    #[test]
    fn small_transcripts_are_untouched() {
        let ls = vec![line("User", "q"), line("Claude", "a")];
        assert_eq!(trim(&ls, TRANSCRIPT_LIMIT), (ls.clone(), 0));
    }

    #[test]
    fn prompt_has_the_brief_wording() {
        let (p, dropped) = turn_prompt("Claude", &["ChatGPT".into(), "Claude 2".into()], &[line("User", "Tabs or spaces?"), line("ChatGPT", "Spaces.")]);
        assert_eq!(dropped, 0);
        assert!(p.starts_with("You are \"Claude\" in a group discussion with ChatGPT and Claude 2 and the user."));
        assert!(p.contains("Reply as Claude. Respond to the others' points directly: agree, disagree, correct or build on them. Be concise. Don't repeat what's already been said."));
        assert!(p.contains("[User]: Tabs or spaces?\n\n[ChatGPT]: Spaces.\n\n"));
        assert_eq!(others_phrase(&["A".into(), "B".into(), "C".into()]), "A, B and C");
    }
}
