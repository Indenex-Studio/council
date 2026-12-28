//! Whether a message really holds the words a card rests on, as its writer's own words. A model picks
//! the words; everything here is plain text matching, and anything unclear counts as no.

/// Stands where quoted or pasted text was, so that no quote can run across the gap.
const GAP: char = '\u{0}';
/// Around a short passage that was in quotation marks.
const OPEN: char = '\u{1}';
const CLOSE: char = '\u{2}';

#[path = "intent.rs"]
mod intent;
pub use intent::{mentions, proposes, requests, settles, takes_back};

use std::ops::Range;

/// Labels that start a line copied from another chat.
const SPEAKERS: &[&str] = &["assistant:", "claude:", "codex:", "chatgpt:", "coordinator:", "worker:", "reviewer:", "council:", "system:", "tool:", "gemini:", "copilot:", "gpt:", "ai:", "model:"];

/// The message without what its writer only passed on: code blocks, quoted lines, tagged blocks,
/// lines copied from a chat, Council's bracketed notes and longer passages in quotation marks.
pub fn own_words(text: &str) -> String {
    let mut out = String::new();
    let mut fence: Option<&str> = None;
    let mut tag: Option<String> = None;
    let mut copied = false;
    // Said whose words come next, but not a word of them yet.
    let mut announced = false;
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
        // "**Claude:** …", "⏺ Claude: …", "- Claude: …"
        let low = t.trim_start_matches(|c: char| !c.is_alphanumeric()).to_lowercase().replace("**", "").replace('_', "");
        if t.is_empty() {
            copied = announced;
        } else if let Some(s) = SPEAKERS.iter().find(|s| low.starts_with(**s)) {
            copied = true;
            announced = low.trim_end().len() == s.len();
        } else {
            announced = !copied && intent::introduces(t);
            copied |= announced;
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

/// Quoted passages of five words or more are left out. A shorter one stays between marks, because a
/// name in quotes belongs to the sentence around it.
fn unquoted(text: &str) -> String {
    let mut out = String::new();
    let v: Vec<char> = text.chars().collect();
    let word = |i: Option<usize>| i.and_then(|i| v.get(i)).is_some_and(|c| c.is_alphanumeric());
    let mut i = 0;
    while i < v.len() {
        let close: &[char] = match v[i] {
            '"' => &['"'],
            '“' | '„' => &['”', '“'],
            '«' => &['»'],
            '`' => &['`'],
            // An apostrophe inside or after a word opens nothing.
            '\'' | '‘' if !word(i.checked_sub(1)) && word(Some(i + 1)) => &['\'', '’'],
            _ => &[],
        };
        let single = matches!(v[i], '\'' | '‘');
        let end = (!close.is_empty())
            .then(|| (i + 1..v.len()).take_while(|&j| !single || v[j] != '\n').find(|&j| close.contains(&v[j]) && !(single && word(Some(j + 1)))))
            .flatten();
        match end {
            Some(end) => {
                let inner: String = v[i + 1..end].iter().collect();
                if inner.split_whitespace().count() >= 5 || inner.contains(GAP) {
                    out.push(GAP);
                } else {
                    out.extend([OPEN].into_iter().chain(inner.chars()).chain([CLOSE]));
                }
                i = end + 1;
            }
            // Opened and never closed: the rest of the line may all be quoted.
            None if !close.is_empty() && !single && !word(i.checked_sub(1)) && word(Some(i + 1)) => {
                out.push(GAP);
                while i < v.len() && v[i] != '\n' {
                    i += 1;
                }
            }
            None => {
                out.push(v[i]);
                i += 1;
            }
        }
    }
    out
}

/// A text as it is compared: lower case, single spaces, no quotation marks.
#[derive(Default)]
struct Plain {
    s: String,
    /// Passages in quotation marks.
    quoted: Vec<Range<usize>>,
    /// Where a sentence or line ends.
    ends: Vec<usize>,
    /// Where an empty line is.
    breaks: Vec<usize>,
}

impl Plain {
    fn new(text: &str) -> Self {
        let v: Vec<char> = text.chars().collect();
        let word = |i: Option<usize>| i.and_then(|i| v.get(i)).is_some_and(|c| c.is_alphanumeric());
        let (mut p, mut open, mut space, mut line) = (Plain::default(), None, false, 0);
        for (i, &c) in v.iter().enumerate() {
            match c {
                OPEN => open = Some(p.s.len()),
                CLOSE => p.quoted.extend(open.take().map(|a| a..p.s.len())),
                '\n' => {
                    if line == p.s.len() {
                        p.breaks.push(line);
                    }
                    line = p.s.len();
                    p.ends.push(line);
                    space = true;
                }
                c if c.is_whitespace() => space = true,
                '"' | '“' | '”' | '„' | '«' | '»' | '`' => {}
                '\'' | '‘' | '’' if !(word(i.checked_sub(1)) && word(Some(i + 1))) => {}
                c => {
                    if std::mem::take(&mut space) && !p.s.is_empty() {
                        p.s.push(' ');
                    }
                    if c == '’' { p.s.push('\'') } else { p.s.extend(c.to_lowercase()) }
                    if c == GAP || (matches!(c, '.' | '!' | '?' | ';') && !word(Some(i + 1))) {
                        p.ends.push(p.s.len());
                    }
                }
            }
        }
        p
    }

    /// Where the writer says it: whole words, and not only as something they quote.
    fn find(&self, quote: &str) -> Vec<Range<usize>> {
        let Some(q) = needle(quote) else { return vec![] };
        let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
        self.s.match_indices(&q).map(|(at, _)| at..at + q.len())
            .filter(|r| !word(self.s[..r.start].chars().next_back()) && !word(self.s[r.end..].chars().next()))
            .filter(|r| !self.quoted.iter().any(|q| q.start <= r.start && r.end <= q.end))
            .collect()
    }

    /// The sentences a passage lies in.
    fn around(&self, r: &Range<usize>) -> &str {
        let a = self.ends.iter().copied().filter(|&e| e <= r.start).max().unwrap_or(0);
        let b = self.ends.iter().copied().filter(|&e| e >= r.end).min().unwrap_or(self.s.len());
        self.s[a..b].trim_matches(|c: char| !c.is_alphanumeric())
    }

    /// The parts of the text that can each hold an idea: "a photo mode and maybe a map editor" has two.
    fn clauses(&self) -> Vec<Range<usize>> {
        let mut cuts: Vec<usize> = self.ends.clone();
        for sep in [",", ":", " and ", " or ", " also ", " plus ", " & "] {
            cuts.extend(self.s.match_indices(sep).map(|(at, _)| at));
        }
        cuts.extend([0, self.s.len()]);
        cuts.sort_unstable();
        cuts.dedup();
        cuts.windows(2).map(|w| w[0]..w[1]).collect()
    }
}

/// The quote as it is compared, or None when it is too short to point at anything.
fn needle(quote: &str) -> Option<String> {
    let q = Plain::new(quote).s;
    let q = q.trim_matches(|c: char| !c.is_alphanumeric()).to_string();
    (q.split(' ').count() >= 2 && q.chars().filter(|c| c.is_alphanumeric()).count() >= 8 && !q.contains(GAP)).then_some(q)
}

/// The writer's own words in `text` include `quote`, whole words only.
pub fn holds(text: &str, quote: &str) -> bool {
    !Plain::new(&own_words(text)).find(quote).is_empty()
}

/// The user pasted this: an assistant wrote the quote, or the whole sentence it is in, before. A few
/// words, as in a list, are only an echo of what was said right here (`near`).
pub fn echoes(earlier: &str, text: &str, quote: &str, near: bool) -> bool {
    let e = Plain::new(earlier).s;
    let own = Plain::new(&own_words(text));
    needle(quote).is_some_and(|q| q.split(' ').count() >= 5 && e.contains(&q))
        || own.find(quote).iter().map(|r| own.around(r)).any(|s| (near || s.split(' ').count() >= 5) && e.contains(s))
}

/// Without its ending, so that "lights" and "lighting" match, and "lightning" doesn't.
fn stem(w: &str) -> String {
    let w = w.strip_suffix("'s").unwrap_or(w);
    if let Some(r) = w.strip_suffix("ies").filter(|r| r.chars().count() >= 3) {
        return format!("{r}y");
    }
    let cut = ["ings", "ing", "ed", "es"].iter().find_map(|e| w.strip_suffix(e).filter(|r| r.chars().count() >= 3))
        .or_else(|| w.strip_suffix('s').filter(|r| r.chars().count() >= 3 && !r.ends_with('s')));
    let s = cut.unwrap_or(w);
    let v: Vec<char> = s.chars().collect();
    // "running", "dropped"
    let twice = cut.is_some() && v.len() > 3 && v[v.len() - 1] == v[v.len() - 2] && !matches!(v[v.len() - 1], 's' | 'l' | 'e');
    let s = if twice { v[..v.len() - 1].iter().collect() } else { s.to_string() };
    s.strip_suffix('e').filter(|r| r.chars().count() >= 3).map(String::from).unwrap_or(s)
}

/// The words that carry a title or sentence.
fn terms(s: &str) -> Vec<String> {
    const COMMON: &[&str] = &[
        "the", "an", "to", "of", "in", "on", "at", "by", "for", "and", "or", "is", "it", "we", "my", "me", "you", "with", "be", "as", "do", "so", "no", "not", "if", "but", "our", "up", "can", "are",
        "was", "has", "had", "how", "why", "who", "add", "new", "get", "let", "let's", "all", "any", "its", "it's", "i'd", "i'll", "i'm", "too", "idea", "could", "should", "would", "want", "make",
        "some", "that", "this", "there", "have", "from", "into", "later", "maybe", "please", "about", "what", "when", "need", "like", "also", "day", "point",
    ];
    let mut v: Vec<String> = Plain::new(s).s.split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|w| w.chars().count() >= 2 && !COMMON.contains(w)).map(stem).collect();
    v.sort();
    v.dedup();
    v
}

fn shared(a: &[String], b: &[String]) -> usize {
    a.iter().filter(|x| b.contains(x)).count()
}

/// The title is about what the quote says: they share a word, and the message holds at least half of
/// the title's words.
pub fn relates(title: &str, text: &str, quote: &str) -> bool {
    let t = terms(title);
    shared(&t, &terms(quote)) >= 1 && shared(&t, &terms(&own_words(text))) * 2 >= t.len()
}

/// Two titles for one idea, wherever they came from: the same words, or most of them about the same
/// thing. "River fishing minigame" is the fishing minigame. "Photo mode filters" aren't the photo mode.
pub fn same_title(a: &str, b: &str) -> bool {
    // "Mini-game" is a minigame, and "day-night" is day and night.
    let (x, y) = (a.replace('-', ""), b.replace('-', ""));
    alike(a, b) || alike(&x, b) || alike(a, &y) || alike(&x, &y)
}

fn alike(a: &str, b: &str) -> bool {
    let (x, y) = (terms(a), terms(b));
    let n = shared(&x, &y);
    n >= 1 && ((n == x.len() && n == y.len()) || (n >= 2 && n * 5 >= (x.len() + y.len() - n) * 3 && head(a).is_some_and(|h| head(b) == Some(h))))
}

/// What a title names: its last word before "for", "with" and the like.
fn head(title: &str) -> Option<String> {
    let t = Plain::new(title).s;
    let mut last = None;
    for w in t.split(|c: char| !c.is_alphanumeric() && c != '\'').filter(|w| !w.is_empty()) {
        if last.is_some() && matches!(w, "for" | "with" | "by" | "in" | "at" | "on" | "of" | "to" | "from" | "near" | "where" | "that" | "so" | "some" | "when" | "later" | "during" | "about" | "around" | "without" | "using" | "as") {
            break;
        }
        last = terms(w).pop().or(last);
    }
    last
}

/// The parts a title means: those that hold most of its words. A word in several of them, as "mode" in
/// "a photo mode and a story mode", tells nothing unless there is no other. All, when it names none.
fn best(title: &[String], all: Vec<usize>, words: impl Fn(usize) -> Vec<String>) -> Vec<usize> {
    let of: Vec<(usize, Vec<String>)> = all.iter().map(|&i| (i, words(i))).collect();
    let own: Vec<String> = title.iter().filter(|t| of.iter().filter(|(_, w)| w.contains(t)).count() == 1).cloned().collect();
    let by = if own.is_empty() { title } else { &own };
    let most = of.iter().map(|(_, w)| shared(by, w)).max().unwrap_or(0);
    if most == 0 {
        return all;
    }
    of.iter().filter(|(_, w)| shared(by, w) == most).map(|(i, _)| *i).collect()
}

/// Two cards from one message stand for one idea: they rest on the same part of it. A title that
/// names no part counts for everything it quotes. A card saved by hand has no quote.
pub fn same_idea(text: &str, a: (&str, Option<&str>), b: (&str, Option<&str>)) -> bool {
    let own = Plain::new(&own_words(text));
    let clauses = own.clauses();
    let parts = |(title, quote): (&str, Option<&str>)| -> Vec<usize> {
        let at = quote.map(|q| own.find(q)).filter(|v| !v.is_empty()).unwrap_or_else(|| vec![0..own.s.len()]);
        let all: Vec<usize> = (0..clauses.len()).filter(|&i| at.iter().any(|r| r.start < clauses[i].end && clauses[i].start < r.end)).collect();
        let t = terms(title);
        // Every part with a word of the title that no other part has.
        let of: Vec<(usize, Vec<String>)> = all.iter().map(|&i| (i, terms(&own.s[clauses[i].clone()]))).collect();
        let own: Vec<String> = t.iter().filter(|t| of.iter().filter(|(_, w)| w.contains(t)).count() == 1).cloned().collect();
        let by = if own.is_empty() { &t } else { &own };
        let named: Vec<usize> = of.iter().filter(|(_, w)| shared(by, w) > 0).map(|(i, _)| *i).collect();
        if named.is_empty() { all } else { named }
    };
    let (x, y) = (parts(a), parts(b));
    same_title(a.0, b.0) || x.iter().any(|i| y.contains(i))
}

/// Says plainly that the speaker will do something. An offer ("if you want, I'll …") is no promise.
pub fn promises(quote: &str) -> bool {
    let q = format!(" {} ", Plain::new(quote).s);
    [" i'll ", " i will ", " i'm going to ", " i am going to ", " we'll ", " we will "].iter().any(|p| q.contains(p))
        && ![" once you ", " after you ", " when you ", " until you ", " as soon as you ", " if you", " want me to", " would you", " should i ", " shall i "].iter().any(|p| q.contains(p))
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
            "You wrote:\n\nLater add a fishing minigame\n\nWhy?",
            "Here's Codex's review:\nadd a fishing minigame\n\nHm",
            "Gemini: add a fishing minigame",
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
    fn a_title_has_to_be_about_the_quote() {
        assert!(relates("Catching fish at the river", "add a fishing minigame by the river", "add a fishing minigame by the river"));
        assert!(relates("Map editor", "maybe a map editor for players", "a map editor for players"));
        assert!(!relates("Fishing minigame", "How is it going with the lamps?", "going with the lamps"));
        assert!(!relates("Replace the lamps with fishing minigames", "How are the lamps going?", "are the lamps going"));
    }

    #[test]
    fn one_message_can_hold_several_ideas() {
        let t = "Not now, but I want a photo mode and maybe a map editor for players. Also a replay system";
        let all = Some("I want a photo mode and maybe a map editor for players");
        assert!(!same_idea(t, ("Photo mode", all), ("Map editor", all)));
        assert!(!same_idea(t, ("Photo mode", Some("I want a photo mode")), ("Replay system", Some("a replay system"))));
        assert!(same_idea(t, ("Photo mode", Some("I want a photo mode")), ("Screenshots for players", Some("want a photo mode"))));
        assert!(same_idea("add a fishing minigame by the river", ("Fishing minigame", Some("add a fishing minigame")), ("River angling", Some("minigame by the river"))));
        assert!(!same_idea("Later:\n- photo mode\n- map editor", ("Photo mode", None), ("Map editor", Some("map editor"))));
        assert!(same_title("Map editor for players", "A player map editor") && same_title("Fishing minigame", "Minigame: fishing"));
        assert!(same_title("Fishing minigame", "River fishing minigame") && same_title("Fishing minigame", "Fishing minigame by the river"));
        for (a, b) in [("Underwater biome", "Underground biome"), ("Interactive map", "Interior map"), ("Multiplayer mode", "Multiplier mode"), ("Photo mode", "Photo mode filters"), ("Lights", "Lightning")] {
            assert!(!same_title(a, b), "{a} / {b}");
        }
        for (a, b) in [("Fishing minigame", "Minigame about fishing by the river"), ("Fishing minigame", "Add a fishing mini-game"), ("Health bars for enemies", "Health bar for an enemy"), ("Village story", "Village stories"), ("Day/night cycle", "Day-night cycle")] {
            assert!(same_title(a, b), "{a} / {b}");
        }
        let craft = "Later we should add a fishing minigame, with rods and bait you can craft.";
        assert!(same_idea(craft, ("Fishing minigame", Some("add a fishing minigame")), ("Craft bait for fishing", Some(craft))));
        let modes = "Later we should add a photo mode and a story mode";
        assert!(!same_idea(modes, ("Photo mode", Some(modes)), ("Story mode", Some(modes))));
        assert!(!same_title("Fishing minigame", "Cooking minigame") && !same_title("Inventory grid", "Inventory grid sorting animations"));
    }

    #[test]
    fn promises_and_echoes() {
        assert!(promises("I'll look into the save bug after this") && promises("We will come back to the shader"));
        assert!(!promises("If you want, I'll look into it") && !promises("Someone could look into it") && !promises("Should I say I'll do it?"));
        assert!(echoes("We could add a fishing minigame by the river.", "What is: add a fishing minigame by the river?", "add a fishing minigame by the river", false));
        assert!(echoes("Next: add a fishing minigame.", "Hm. Add a fishing minigame. Why?", "add a fishing minigame", true), "a whole sentence of theirs");
        assert!(!echoes("We could add a fishing minigame.", "Keep the fishing minigame for later.", "the fishing minigame", true), "naming it isn't quoting it");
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
