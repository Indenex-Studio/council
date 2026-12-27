//! Whether a message really holds the words a card rests on, as its writer's own words. A model picks
//! the words; everything here is plain text matching, and anything unclear counts as no.

/// Stands where quoted or pasted text was, so that no quote can run across the gap.
const GAP: char = '\u{0}';

/// Labels that start a line copied from another chat.
const SPEAKERS: &[&str] = &["assistant:", "claude:", "codex:", "chatgpt:", "coordinator:", "worker:", "reviewer:", "council:", "system:", "tool:"];

/// The message without what its writer only passed on: code blocks, quoted lines, tagged blocks,
/// lines copied from a chat, Council's bracketed notes and longer passages in quotation marks.
pub fn own_words(text: &str) -> String {
    let mut out = String::new();
    let mut fence: Option<&str> = None;
    let mut tag: Option<String> = None;
    let mut copied = false;
    for line in text.lines() {
        let t = line.trim_start();
        if let Some(f) = fence {
            if t.starts_with(f) {
                fence = None;
            }
            continue;
        }
        if let Some(end) = &tag {
            if t.contains(end.as_str()) {
                tag = None;
            }
            continue;
        }
        if let Some(f) = ["```", "~~~"].into_iter().find(|f| t.starts_with(f)) {
            fence = Some(f);
            out.push(GAP);
            continue;
        }
        if let Some(name) = open_tag(t) {
            let end = format!("</{name}");
            if !t.contains(&end) {
                tag = Some(end);
            }
            out.push(GAP);
            continue;
        }
        let low = t.to_lowercase();
        if t.is_empty() {
            copied = false;
        } else if SPEAKERS.iter().any(|s| low.starts_with(s)) {
            copied = true;
        }
        if copied || t.starts_with('>') || t.starts_with('[') {
            out.push(GAP);
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    unquoted(&out)
}

/// `name` when the line starts with `<name …>`.
fn open_tag(line: &str) -> Option<String> {
    let rest = line.strip_prefix('<')?;
    let name: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).collect();
    (rest.starts_with(|c: char| c.is_ascii_alphabetic()) && rest.contains('>')).then_some(name)
}

/// Without passages of five words or more in double quotation marks. A name in quotes stays.
fn unquoted(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(a) = rest.find(['"', '“']) {
        let open = rest[a..].chars().next().unwrap_or('"');
        let inner = a + open.len_utf8();
        let Some(len) = rest[inner..].find(if open == '“' { '”' } else { '"' }) else { break };
        let end = inner + len + if open == '“' { '”'.len_utf8() } else { 1 };
        if rest[inner..inner + len].split_whitespace().count() >= 5 {
            out.push_str(&rest[..a]);
            out.push(GAP);
        } else {
            out.push_str(&rest[..end]);
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

fn plain(s: &str) -> String {
    s.to_lowercase().replace(['’', '‘'], "'").replace(['“', '”'], "\"").replace(GAP, " \u{0} ").split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The quote as it is compared, or None when it is too short to point at anything.
fn needle(quote: &str) -> Option<String> {
    let q = plain(quote);
    let q = q.trim_matches(|c: char| !c.is_alphanumeric()).to_string();
    (q.split(' ').count() >= 2 && q.chars().filter(|c| c.is_alphanumeric()).count() >= 8 && !q.contains(GAP)).then_some(q)
}

/// The writer's own words in `text` include `quote`, whole words only.
pub fn holds(text: &str, quote: &str) -> bool {
    let Some(q) = needle(quote) else { return false };
    let own = plain(&own_words(text));
    let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    own.match_indices(&q).any(|(at, _)| !word(own[..at].chars().next_back()) && !word(own[at + q.len()..].chars().next()))
}

/// The quote is a passage an assistant wrote before: pasted back, not the user's own.
pub fn echoes(earlier: &str, quote: &str) -> bool {
    needle(quote).is_some_and(|q| q.split(' ').count() >= 5 && plain(earlier).contains(&q))
}

/// Says plainly that the speaker will do something. An offer ("if you want, I'll …") is no promise.
pub fn promises(quote: &str) -> bool {
    let q = format!(" {} ", plain(quote));
    [" i'll ", " i will ", " i'm going to ", " i am going to ", " we'll ", " we will "].iter().any(|p| q.contains(p))
        && ![" if you", " want me to", " would you", " should i ", " shall i "].iter().any(|p| q.contains(p))
}

/// The words that say what a text is about, cut short so that "lights" and "lighting" match.
fn subject(s: &str) -> std::collections::BTreeSet<String> {
    const COMMON: &[&str] = &[
        "about", "after", "again", "also", "another", "back", "because", "before", "being", "could", "does", "doing", "done", "from", "have", "having", "into", "just", "later", "like", "make", "maybe",
        "more", "need", "needs", "please", "really", "should", "some", "something", "sometime", "still", "take", "than", "that", "their", "them", "then", "there", "these", "they", "thing", "things", "think",
        "this", "those", "time", "user", "want", "wants", "well", "were", "what", "when", "where", "which", "while", "will", "with", "work", "would", "your", "you're", "i'll", "we'll",
    ];
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 4 && !COMMON.contains(w))
        .map(|w| w.chars().take(5).collect())
        .collect()
}

/// Work, a question or a card that may well be about the same thing. Errs towards yes.
pub fn covers(request: &str, title: &str, body: &str) -> bool {
    let want = subject(request);
    if want.is_empty() {
        return true;
    }
    let (t, b) = (subject(title), subject(body));
    let in_title = want.intersection(&t).count();
    let anywhere = want.iter().filter(|w| t.contains(*w) || b.contains(*w)).count();
    in_title >= want.len().min(2) || anywhere * 5 >= want.len() * 3
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_writers_own_words_count() {
        assert!(holds("Fix the lamp. Later we should add a day/night cycle!", "we should add a  Day/night cycle"));
        assert!(holds("Add a mode called \"zen mode\" some day", "add a mode called \"zen mode\""));
        assert!(holds("I’d like a fishing minigame", "I'd like a fishing minigame"));
        for passed_on in [
            "> we could add a fishing minigame\nno",
            "```\nTODO add a fishing minigame\n```\nwhat is this?",
            "```\nTODO add a fishing minigame",
            "<pasted_content id=\"1\">\nadd a fishing minigame\n</pasted_content>\nthoughts?",
            "[Council] Thread 3 wants to add a fishing minigame",
            "[Coordinator]: add a fishing minigame",
            "Claude: we could\nadd a fishing minigame\n\nwhat does it mean?",
            "you wrote \"later we could add a fishing minigame here\", why?",
            "you wrote “later we could add a fishing minigame here”, why?",
        ] {
            assert!(!holds(passed_on, "add a fishing minigame"), "{passed_on}");
        }
        assert!(!holds("add a fish\n> quoted\ning minigame", "add a fish ing minigame"), "not across a gap");
        assert!(!holds("Readd a fishing minigame", "add a fishing minigame"), "whole words");
        assert!(!holds("yes", "yes") && !holds("do it", "do it") && !holds("anything", ""));
    }

    #[test]
    fn promises_and_echoes() {
        assert!(promises("I'll look into the save bug after this") && promises("We will come back to the shader"));
        assert!(!promises("If you want, I'll look into it") && !promises("Someone could look into it") && !promises("Should I say I'll do it?"));
        assert!(echoes("We could add a fishing minigame by the river.", "add a fishing minigame by the river"));
        assert!(!echoes("We could add a fishing minigame.", "fishing minigame"), "naming it isn't quoting it");
    }

    #[test]
    fn work_on_the_same_subject_is_noticed() {
        let ask = "Check why the lantern lights flicker";
        assert!(covers(ask, "Fix flickering lantern lighting", ""));
        assert!(covers(ask, "Rendering pass", "Look at the lantern. Its lights flicker at night."));
        assert!(!covers(ask, "Inventory grid", "Drag and drop items between slots"));
        assert!(covers("do it later", "Anything", ""), "nothing to tell it apart by");
    }
}
