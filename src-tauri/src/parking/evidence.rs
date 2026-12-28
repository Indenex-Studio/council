//! Whether a message really holds the words a card rests on, as its writer's own words. A model picks
//! the words; everything here is plain text matching, and anything unclear counts as no.

/// Stands where quoted or pasted text was, so that no quote can run across the gap.
const GAP: char = '\u{0}';
/// Around a short passage that was in quotation marks.
const OPEN: char = '\u{1}';
const CLOSE: char = '\u{2}';

use std::ops::Range;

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
}

impl Plain {
    fn new(text: &str) -> Self {
        let v: Vec<char> = text.chars().collect();
        let word = |i: Option<usize>| i.and_then(|i| v.get(i)).is_some_and(|c| c.is_alphanumeric());
        let (mut p, mut open, mut space) = (Plain::default(), None, false);
        for (i, &c) in v.iter().enumerate() {
            match c {
                OPEN => open = Some(p.s.len()),
                CLOSE => p.quoted.extend(open.take().map(|a| a..p.s.len())),
                '\n' => { p.ends.push(p.s.len()); space = true; }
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

/// As [holds], for something the user proposes: not where they only tell an assistant what it said
/// ("you suggested a fishing minigame, why?"), unless they say they want it.
pub fn proposes(text: &str, quote: &str) -> bool {
    let own = Plain::new(&own_words(text));
    let found = own.find(quote);
    found.iter().any(|r| {
        let s = format!(" {} ", own.around(r));
        let has = |v: &[&str]| v.iter().any(|w| s.contains(w));
        let told = has(&[" you said", " you suggest", " you propos", " you mention", " you wrote", " you recommend", " your suggestion", " your idea", " your proposal",
            " claude s", " codex s", " chatgpt s", " coordinator s", " reviewer s", " worker s", " assistant s"])
            && has(&[" said", " suggest", " propos", " mention", " wrote", " recommend", " your ", " says"]);
        !told || has(&[" later", " park ", " want ", " i'd like ", " let's ", " some day", " someday", " at some point", " save ", " keep "])
    })
}

/// The user pasted this: an assistant wrote the quote, or the whole sentence it is in, before.
pub fn echoes(earlier: &str, text: &str, quote: &str) -> bool {
    let e = Plain::new(earlier).s;
    let own = Plain::new(&own_words(text));
    needle(quote).is_some_and(|q| q.split(' ').count() >= 5 && e.contains(&q))
        || own.find(quote).iter().any(|r| e.contains(own.around(r)))
}

/// The words that carry a title or sentence, cut short so that "lights" and "lighting" match.
fn terms(s: &str) -> Vec<String> {
    const COMMON: &[&str] = &[
        "the", "an", "to", "of", "in", "on", "at", "by", "for", "and", "or", "is", "it", "we", "my", "me", "you", "with", "be", "as", "do", "so", "no", "not", "if", "but", "our", "up", "can", "are",
        "was", "has", "had", "how", "why", "who", "add", "new", "get", "let", "let's", "all", "any", "its", "it's", "i'd", "i'll", "i'm", "too", "idea", "could", "should", "would", "want", "make",
        "some", "that", "this", "there", "have", "from", "into", "later", "maybe", "please", "about", "what", "when", "need", "like", "also", "day", "point",
    ];
    let mut v: Vec<String> = Plain::new(s).s.split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|w| w.chars().count() >= 2 && !COMMON.contains(w)).map(|w| w.chars().take(5).collect()).collect();
    v.sort();
    v.dedup();
    v
}

fn alike(a: &str, b: &str) -> bool {
    let (s, l) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    s == l || (l.starts_with(s) && (s.chars().count() >= 4 || l[s.len()..] == *"s"))
}

fn shared(a: &[String], b: &[String]) -> usize {
    a.iter().filter(|x| b.iter().any(|y| alike(x, y))).count()
}

/// The title is about what the quote says: they share a word, and the message holds at least half of
/// the title's words.
pub fn relates(title: &str, text: &str, quote: &str) -> bool {
    let t = terms(title);
    shared(&t, &terms(quote)) >= 1 && shared(&t, &terms(&own_words(text))) * 2 >= t.len()
}

/// Two titles for one idea, wherever they came from.
pub fn same_title(a: &str, b: &str) -> bool {
    let (a, b) = (terms(a), terms(b));
    let n = shared(&a, &b);
    n >= 2 && n * 5 >= (a.len() + b.len() - n) * 3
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
        let named: Vec<usize> = all.iter().copied().filter(|&i| shared(&t, &terms(&own.s[clauses[i].clone()])) > 0).collect();
        if named.is_empty() { all } else { named }
    };
    let (x, y) = (parts(a), parts(b));
    same_title(a.0, b.0) || x.iter().any(|i| y.contains(i))
}

/// Says plainly that the speaker will do something. An offer ("if you want, I'll …") is no promise.
pub fn promises(quote: &str) -> bool {
    let q = format!(" {} ", Plain::new(quote).s);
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
    fn a_quoted_or_reported_suggestion_is_not_the_users_proposal() {
        for t in ["You wrote \"add a fishing minigame\", why?", "'add a fishing minigame' - what is that?", "What is `add a fishing minigame`?", "«add a fishing minigame»?", "“Add a fishing minigame”?",
            "You suggested to add a fishing minigame. Why?", "The worker said to add a fishing minigame?"] {
            assert!(!proposes(t, "add a fishing minigame"), "{t}");
        }
        for t in ["The players' houses are fine, add a fishing minigame for the dogs' owners", "You suggested to add a fishing minigame, let's park that for later", "Some day add a fishing minigame"] {
            assert!(proposes(t, "add a fishing minigame"), "{t}");
        }
        assert!(proposes("Add a mode called 'zen mode' some day", "Add a mode called 'zen mode'"));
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
        assert!(!same_title("Fishing minigame", "Cooking minigame") && !same_title("Inventory grid", "Inventory grid sorting animations"));
    }

    #[test]
    fn promises_and_echoes() {
        assert!(promises("I'll look into the save bug after this") && promises("We will come back to the shader"));
        assert!(!promises("If you want, I'll look into it") && !promises("Someone could look into it") && !promises("Should I say I'll do it?"));
        assert!(echoes("We could add a fishing minigame by the river.", "What is: add a fishing minigame by the river?", "add a fishing minigame by the river"));
        assert!(echoes("Next: add a fishing minigame.", "Hm. Add a fishing minigame. Why?", "add a fishing minigame"), "a whole sentence of theirs");
        assert!(!echoes("We could add a fishing minigame.", "Keep the fishing minigame for later.", "the fishing minigame"), "naming it isn't quoting it");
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
