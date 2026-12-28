//! What a message says about the words a card rests on: that its writer wants the thing, puts it off,
//! doesn't want it, or only repeats what somebody else said. Plain word lists, read clause by clause.
//! Nothing here has to recognise every idea. A sentence it can't place makes no card, and the user can
//! always save it by hand.

use super::{best, own_words, shared, terms, Plain, GAP};
use std::ops::Range;

/// "Not now" in other words, and negations that mean the opposite. Read before everything else.
const REPLACED: &[(&str, &str)] = &[
    (" do not ", " dont "), (" does not ", " doesnt "), (" did not ", " didnt "), (" is not ", " isnt "), (" should not ", " shouldnt "), (" will not ", " wont "), (" can not ", " cant "), (" cannot ", " cant "),
    (" dont want to forget ", " later "), (" dont forget to ", " please "), (" dont forget that ", " note that "), (" dont forget ", " later "), (" shouldnt forget ", " later "), (" dont want to lose this idea ", " later "), (" never forget ", " later "),
    (" not right now ", " later "), (" not now ", " later "), (" not yet ", " later "), (" not today ", " later "), (" not this week ", " later "),
    (" no rush ", " later "), (" no hurry ", " later "), (" not urgent ", " later "), (" why not ", " maybe "), (" why dont we ", " maybe we "), (" for now ", " "),
    (" isnt urgent ", " later "), (" keep in mind that ", " note that "), (" keep in mind the ", " note the "), (" low priority ", " later "), (" i would ", " id "), (" we would ", " wed "), (" let us ", " lets "), (" itd ", " it would "), (" thatd ", " that would "), (" sooner or later ", " "),
];
/// Put off, or set aside to come back to.
const DEFER: &[&str] = &[
    " later ", " parking lot ", " some day ", " someday ", " one day ", " at some point ", " eventually ", " in the future ", " in future ", " down the road ", " down the line ",
    " next version ", " next release ", " next update ", " after release ", " after the release ", " after launch ", " after the launch ", " backlog ", " another time ", " another day ", " sometime ",
    " when we have time ", " when i have time ", " when theres time ", " if theres time ", " if we have time ", " long term ", " nice to have ", " wishlist ", " wish list ", " keep in mind ", " keep it in mind ", " keep that in mind ", " sequel ",
    " park that ", " park this ", " park it ", " park them ", " park these ", " park both ", " lets park ", " please park ", " also park ",
    " save that for ", " save this for ", " save it for ", " keep that for ", " keep this for ", " keep it for ",
];
/// The user's own wish or idea.
const WISH: &[&str] = &[
    " i wish ", " we should ", " we could ", " we might add ", " we might want ", " we might build ", " would be nice ", " would be cool ", " would be great ", " would be fun ", " would be good ", " would be neat ", " would be awesome ", " would be amazing ", " would be lovely ", " would be really ", " would be so ",
    " what if ", " my idea ", " an idea ", " another idea ", " new idea ", " side idea ", " idea for ", " ideas for ", " i was thinking ", " ive been thinking ", " im thinking ", " i propose ", " i suggest ", " id suggest ", " id propose ", " my suggestion ", " my proposal ",
    " wouldnt it be ", " shouldnt we ", " couldnt we ", " players should ", " players could ", " there should be ", " there could be ", " imagine ",
];
/// The same, unless they are about something that is there: "I want a photo mode", not "I want the button blue".
const WISH_FOR: &[&str] = &[" i want ", " i also want ", " i still want ", " i really want ", " we want ", " id like ", " id also like ", " id really like ", " id love ", " id also love ", " wed like ", " wed love ", " how about ", " what about ", " maybe ", " perhaps "];
/// Already there, or somebody to do it.
const PRESENT: &[&str] = &["the", "it", "this", "that", "these", "those", "you", "your", "my", "our", "everything", "all", "them"];
/// The user takes up something that was said.
const ADOPT: &[&str] = &[
    " i like ", " i love ", " i want ", " i also want ", " id like ", " id love ", " i agree ", " lets ", " park that ", " park this ", " park it ", " good idea ", " great idea ", " nice idea ", " we should ", " for later ", " do that later ", " do it later ", " add it later ", " add that later ", " in mind ",
];
const UNWANTED: &[&str] = &[
    " dont want ", " doesnt want ", " didnt want ", " never wanted ", " never want ", " dont need ", " doesnt need ", " no longer want ", " no longer need ", " no longer needed ", " dont like ", " didnt like ", " dont add ", " dont do ", " dont build ",
    " dont make ", " dont implement ", " dont include ", " dont have to ", " dont bother ", " dont park ", " dont save ", " dont think we ", " dont think i ", " dont think it ", " dont think that ", " dont think this ", " dont really want ", " we shouldnt ", " you shouldnt ",
    " there shouldnt ", " it shouldnt ", " should never ", " must never ", " we wont ", " i wont ", " im not going to ", " were not going to ", " we are not going to ", " i hate ", " dont care ", " not interested ", " no interest ", " rather not ",
    " not worth ", " bad idea ", " terrible idea ", " stupid idea ", " not a good idea ", " not a fan ", " forget about ", " forget it ", " forget that ", " forget the ", " forget this ", " never mind ", " nevermind ", " no need ", " im against ",
    " i am against ", " isnt needed ", " not needed ", " unnecessary ", " overkill ", " out of scope ", " scrap that ", " scrap the ", " scrap it ", " cancel that ", " cancel the ", " cancel it ", " drop that idea ", " drop the idea ", " no thanks ", " wouldnt want ",
    " wouldnt add ", " nobody wants ", " not add ", " not have ", " not want ", " i doubt ", " not sure we ", " not sure i ", " not sure if ", " not sure about ", " not sure that ", " not convinced ", " should avoid ", " isnt worth ", " nah ", " nope ", " wouldnt bother ", " dont see why ", " dont see the point ", " dont see a point ", " no point ", " rather we didnt ", " rather you didnt ", " rather leave ", " leave out ", " leave the ", " leaving out ",
];
/// As [UNWANTED], where a clause starts with it.
const UNWANTED_START: &[&str] = &[" no ", " not ", " never ", " without ", " instead of ", " rather than ", " skip ", " drop ", " forget ", " scrap ", " cancel ", " ditch ", " avoid ", " get rid of "];
/// The user has seen to it.
const SEEN_TO: &[&str] = &[" ill do it ", " i will do it ", " ill do that ", " do it myself ", " fix it myself ", " found it ", " fixed it ", " solved it ", " already fixed ", " already solved ", " already done ", " sorted it ", " figured it out "];
/// Leaves off a request. "I don't want" isn't here: "I don't want the savegame to lose it" asks for it.
const WITHDRAWN: &[&str] = &[" never mind ", " nevermind ", " forget about ", " forget it ", " dont need ", " no longer need ", " no longer needed ", " no need ", " not needed ", " isnt needed ", " dont bother ", " not important ", " isnt important ", " no longer important ", " leave it ", " dont care ", " not worth ", " isnt worth ", " dont want it ", " dont want that ", " dont want you to ", " no longer want "];
/// Waiting for something, by the user's word.
const HELD: &[&str] = &[
    " hold ", " on hold ", " hold off ", " wait ", " waiting ", " until ", " once ", " postpone ", " postponed ", " pause ", " paused ", " blocked ", " on ice ", " afterwards ", " when youre ", " when you are ", " when thats ", " before you start ", " after that ", " after this ",
    " tomorrow ", " next week ", " next month ", " after you ", " queue ", " queued ", " not before ", " can sit ", " whenever ", " when you get ", " when you have ",
];
const NOW: &[&str] = &[" now ", " right now ", " today ", " right away ", " immediately ", " asap ", " first ", " at once ", " straight away "];
/// An instruction to whoever is reading, not a wish.
const ORDER: &[&str] = &[" i want you ", " id like you ", " i need you ", " i would like you ", " can you ", " could you ", " would you ", " will you ", " please ", " you should ", " you need ", " you must ", " you can ", " we need to ", " we have to ", " we must "];
/// Wants an answer, not a feature.
const ASKS_TO_KNOW: &[&str] = &[" to know ", " to understand ", " to ask ", " to make sure ", " to be sure ", " to check ", " to verify ", " to confirm ", " wondering "];
/// Work on the repository.
const CHORES: &[&str] = &[" the tests ", " tests ", " unit test ", " pull request ", " a pr ", " the pr ", " the build ", " the ci ", " ci ", " the branch ", " commit ", " typecheck ", " changelog ", " lint ", " linter ", " merge conflict ", " merge conflicts "];

const PRONOUNS: &[&str] = &["it", "that", "this", "them", "those", "these", "both"];
const OPENERS: &[&str] = &[
    "please", "and", "also", "then", "so", "ok", "okay", "yes", "now", "later", "next", "first", "maybe", "perhaps", "afterwards", "eventually", "someday", "hey", "great", "thanks", "good", "well", "still", "just", "but", "actually", "oh", "hm", "hmm", "to",
];
const OPENING: &[&str] = &[
    "we should", "you should", "we need to", "you need to", "we have to", "we must", "we could", "we can", "i want you to", "id like you to", "i need you to", "i would like you to", "i want to", "we want to", "id like to", "id love to", "can you", "could you", "would you", "will you", "make sure to",
    "make sure you", "could we", "can we", "should we", "it would be nice to", "it would be good to", "it would be great to", "some day", "at some point", "in the future", "one day", "i also want to", "we might", "lets", "i think", "i guess", "i believe", "i also think",
];
/// Running the work, whenever it is to happen.
const RUN_VERBS: &[&str] = &["run", "rerun", "commit", "push", "merge", "rebase", "deploy", "restart", "recheck", "retest", "rebuild", "typecheck", "revert", "squash", "publish", "continue", "proceed", "resume", "finish"];
/// The same, when it is about what is already there.
const CHECK_VERBS: &[&str] = &["test", "check", "review", "verify", "release", "tag", "build", "open", "close", "stop", "start", "do", "go"];
/// An ordinary task, unless the user puts it off.
const TASK_VERBS: &[&str] = &["fix", "debug", "clean", "cleanup", "update", "upgrade", "refactor", "investigate", "look", "check", "test", "review", "verify", "rename", "move", "explain", "tell", "show", "read", "find", "write", "document", "format", "use"];
/// A change to something that is there, when "the" or the like follows.
const CHANGE_VERBS: &[&str] = &["make", "change", "remove", "delete", "replace", "set", "turn", "swap", "tweak", "adjust", "reduce", "increase", "improve", "polish", "put", "give", "keep", "let", "simplify", "optimize", "optimise", "speed", "cut", "add"];
const THE: &[&str] = &["the", "it", "this", "that", "these", "all", "your", "my", "our", "everything", "again", "tests", "test", "to", "with", "on", "and", "cargo", "npm", "git", "ci", "them", "a", "up", "ahead"];
const ASK_VERBS: &[&str] = &[
    "add", "make", "create", "build", "write", "implement", "change", "remove", "delete", "move", "rename", "replace", "set", "put", "give", "tell", "show", "explain", "find", "figure", "see", "try", "use", "turn", "reduce", "increase", "improve", "speed", "stop", "let", "get", "have", "keep", "fix", "debug", "clean",
    "update", "upgrade", "refactor", "investigate", "look", "check", "test", "review", "verify", "document", "compare", "measure", "send", "draw", "design", "list", "answer", "describe", "open", "close", "split", "restore", "bring",
];

const WHO: &[&str] = &["you", "claude", "codex", "chatgpt", "gpt", "gemini", "copilot", "coordinator", "reviewer", "worker", "assistant", "council", "bot", "ai", "model", "he", "she", "they", "someone", "somebody", "it", "doc", "docs", "document", "plan", "report", "readme", "article", "friend", "message", "reply", "answer", "summary"];
const SAID: &[&str] = &[
    "said", "say", "says", "saying", "suggest", "suggested", "suggests", "suggesting", "propose", "proposed", "proposes", "proposing", "mention", "mentioned", "mentions", "wrote", "write", "writes", "written", "recommend", "recommended", "recommends", "told", "listed", "lists", "offered", "offers", "claimed", "claims", "asked", "thinks", "thought", "planned", "brought", "pitched", "raised", "floated",
];
const TOLD: &[&str] = &[
    " your suggestion ", " your suggestions ", " your idea ", " your ideas ", " your proposal ", " your plan ", " your list ", " your message ", " your reply ", " your answer ", " your recommendation ", " your comment ", " your todo ", " according to ", " suggested by ", " proposed by ", " recommended by ",
    " suggestion from ", " suggestion of ", " suggestion to ", " idea from ", " the suggestion ", " the suggested ", " the proposed ", " the proposal ", " the recommendation ", " as suggested ", " as proposed ", " quote ", " quoting ", " feedback from ", " notes from ", " comments from ", " review from ", " you came up with ", " claude came up with ", " codex came up with ",
];

#[derive(Clone, Copy, PartialEq, Debug)]
enum Sense {
    Wish,
    Defer,
    Unwanted,
    Nothing,
}

/// A clause, and which sentence it is in.
struct Piece {
    at: Range<usize>,
    sentence: usize,
    /// Its words between single spaces, without marks or what stands in quotation marks.
    words: String,
}

struct Text {
    own: Plain,
    pieces: Vec<Piece>,
    sentences: Vec<Range<usize>>,
}

fn has(words: &str, list: &[&str]) -> bool {
    list.iter().any(|w| words.contains(w))
}

fn words(s: &str) -> String {
    let s: String = s.to_lowercase().chars().filter(|c| !matches!(c, '\'' | '’' | '‘')).map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
    // "Two seconds later the game crashes" puts nothing off.
    const SPANS: &[&str] = &["second", "seconds", "minute", "minutes", "hour", "hours", "day", "days", "week", "weeks", "month", "months", "year", "years", "frame", "frames", "turn", "turns", "moment", "moments", "level", "levels", "line", "lines", "tick", "ticks"];
    let all: Vec<&str> = s.split_whitespace().collect();
    let span = |i: usize| all.get(i + 1) == Some(&"later") && SPANS.contains(&all[i]);
    let kept: Vec<&str> = all.iter().enumerate().filter(|&(i, _)| !span(i) && !(i > 0 && span(i - 1))).map(|(_, w)| *w).collect();
    let mut s = format!(" {} ", kept.join(" "));
    for (a, b) in REPLACED {
        s = s.replace(a, b);
    }
    s
}

/// The clause from its first word that isn't small talk or a way to begin.
fn body(words: &str) -> &str {
    let mut s = words.trim();
    loop {
        let rest = OPENING.iter().chain(OPENERS).find_map(|o| s.strip_prefix(o).filter(|r| r.is_empty() || r.starts_with(' ')));
        match rest {
            Some(r) => s = r.trim_start(),
            None => return s,
        }
    }
}

/// Something is to be parked, not a park in the game.
fn parks(words: &str) -> bool {
    has(words, &[" park that ", " park this ", " park it ", " park them ", " park these ", " park both ", " parking lot ", " lets park ", " please park ", " also park "]) || words.starts_with(" park ")
}

fn defers(words: &str) -> bool {
    has(words, DEFER) || parks(words)
}

fn wishes(words: &str) -> bool {
    has(words, WISH)
        || [" idea ", " ideas ", " more ideas ", " some ideas ", " side ideas "].iter().any(|w| words.starts_with(w))
        || WISH_FOR.iter().any(|w| words.match_indices(w).any(|(at, _)| !words[at + w.len()..].split(' ').next().is_some_and(|n| n.is_empty() || PRESENT.contains(&n))))
}

/// Speaks of trouble.
fn fails(words: &str) -> bool {
    const FAIL: &[&str] = &["crash", "flicker", "break", "broke", "fail", "lose", "losing", "lost", "loses", "disappear", "vanish", "corrupt", "freez", "froze", "stutter", "leak", "glitch", "bug", "wrong", "empty", "stuck", "miss", "drop", "error", "problem", "issue", "forget", "gone"];
    words.split(' ').any(|w| FAIL.iter().any(|f| w.starts_with(f)))
}

/// What the clause says by itself. Once it has said what the user wants, the reason they give doesn't
/// count: "a setting so you don't have to hold the button". After "I was thinking that", all of it does.
fn sense(words: &str) -> Sense {
    let main = [" so ", " where ", " which ", " because ", " who ", " when "].iter().filter_map(|w| words.find(w)).filter(|&at| at > 0).min().map(|at| format!("{} ", &words[..at]));
    if let Some(m) = main.filter(|m| !has(m, &[" think ", " thinking ", " thought ", " realised ", " realized ", " decided ", " know ", " feel ", " believe ", " that "]) && !terms(m).is_empty()) {
        let s = whole(&m);
        if matches!(s, Sense::Wish | Sense::Defer) {
            return if s == Sense::Wish && defers(words) { Sense::Defer } else { s };
        }
    }
    whole(words)
}

fn whole(words: &str) -> Sense {
    let start = words.trim_start_matches(" and").trim_start_matches(" but").trim_start_matches(" so");
    if has(words, UNWANTED) || UNWANTED_START.iter().any(|w| start.starts_with(w) && start.len() > w.len()) {
        let soon = has(words, NOW) || words.contains(" yet ");
        return if soon && !has(words, &[" anymore ", " any more ", " never "]) { Sense::Defer } else { Sense::Unwanted };
    }
    let wish = wishes(words);
    // "The game eventually crashes in the harbor" tells what happens.
    let first = body(words).split(' ').next().unwrap_or("");
    let tells = !wish && !parks(words) && PRESENT.contains(&first) && (fails(words) || has(words, &[" is ", " are ", " was ", " were "]));
    if defers(words) && !tells {
        Sense::Defer
    } else if wish {
        Sense::Wish
    } else {
        Sense::Nothing
    }
}

/// Words of an utterance, a list of them, or a review.
const SAYING: &[&str] = &["idea", "ideas", "suggestion", "suggestions", "proposal", "proposals", "plan", "list", "words", "recommendation", "recommendations", "review", "feedback", "notes", "comment", "comments", "message", "reply", "answer", "todo", "todos"];

/// Repeats what somebody else said.
fn told(words: &str) -> bool {
    let v: Vec<&str> = words.split_whitespace().collect();
    // "The AI to write its own quests": only "you write" and "it writes" tell.
    let says = |who: &str, w: &str| SAID.contains(&w) && (who == "you" || !matches!(w, "say" | "write" | "suggest" | "propose" | "mention" | "recommend"));
    has(words, TOLD) || v.iter().enumerate().any(|(i, w)| {
        let next = || v[i + 1..].iter().take(3);
        (WHO.contains(w) && next().any(|n| says(w, n)))
            || (*w == "your" && next().any(|n| SAYING.contains(n)))
            || (!matches!(*w, "you" | "it" | "its") && (WHO.contains(w) || w.strip_suffix('s').is_some_and(|w| WHO.contains(&w))) && next().next().is_some_and(|n| SAYING.contains(n)))
    })
}

/// A line that only says whose words come next.
pub(super) fn introduces(line: &str) -> bool {
    let w = words(line);
    line.trim_end().ends_with(':') && (told(&w) || has(&w, &[" from claude ", " from codex ", " from chatgpt ", " from the assistant ", " from the coordinator ", " from the reviewer ", " from the worker "]))
}

/// The clause speaks of what was named before it.
fn points_back(words: &str) -> bool {
    let v: Vec<&str> = words.split_whitespace().collect();
    v.len() <= 3 || v.iter().any(|w| PRONOUNS.contains(w))
}

impl Text {
    fn new(text: &str) -> Self {
        let own = Plain::new(&own_words(text));
        let mut ends = own.ends.clone();
        ends.extend([0, own.s.len()]);
        ends.sort_unstable();
        ends.dedup();
        let sentences: Vec<Range<usize>> = ends.windows(2).map(|w| w[0]..w[1]).filter(|r| own.s[r.clone()].contains(|c: char| c.is_alphabetic() || c == GAP)).collect();
        let mut pieces = vec![];
        for (n, r) in sentences.iter().enumerate() {
            let mut cuts = vec![r.start, r.end];
            for sep in [", ", ": ", "; ", " but ", " though ", " however ", " instead of ", " rather than ", " - ", " – ", " — ", " ("] {
                cuts.extend(own.s[r.clone()].match_indices(sep).map(|(at, s)| r.start + at + if s.starts_with(' ') { 0 } else { 1 }));
            }
            cuts.sort_unstable();
            cuts.dedup();
            for w in cuts.windows(2) {
                let mut plain = String::new();
                for (i, c) in own.s[w[0]..w[1]].char_indices() {
                    let quoted = own.quoted.iter().any(|q| q.contains(&(w[0] + i)));
                    plain.push(if quoted { ' ' } else { c });
                }
                pieces.push(Piece { at: w[0]..w[1], sentence: n, words: words(&plain) });
            }
        }
        Text { own, pieces, sentences }
    }

    fn sentence(&self, n: usize) -> impl DoubleEndedIterator<Item = usize> + '_ {
        (0..self.pieces.len()).filter(move |&i| self.pieces[i].sentence == n)
    }

    fn said(&self, n: usize) -> &str {
        self.own.s[self.sentences[n].clone()].trim()
    }

    fn is_item(&self, n: usize) -> bool {
        let s = self.said(n);
        // "1." ends as a sentence of its own, just before this one.
        let before = self.own.s[..self.sentences[n].start].trim_end();
        let number = s.trim_start_matches(|c: char| c.is_ascii_digit());
        s.starts_with(['-', '*', '•', '+']) || (number.len() < s.len() && number.starts_with([')', '.'])) || before.strip_suffix(['.', ')']).is_some_and(|b| b.ends_with(|c: char| c.is_ascii_digit()))
    }

    /// The sentence before the list this one is an item of. A list may do without marks, when its lines
    /// are only names.
    fn heading(&self, n: usize) -> Option<usize> {
        let mut k = n;
        let mut marked = false;
        while !self.said(k).ends_with(':') {
            let w = words(self.said(k));
            let item = self.is_item(k);
            marked |= item;
            // What follows a list with marks and has none is no longer in it. Nor is a new paragraph.
            let apart = self.own.breaks.iter().any(|&b| b <= self.sentences[k].start && k > 0 && b >= self.sentences[k - 1].end);
            if (marked && !self.is_item(n)) || (apart && !item && !self.said(k.saturating_sub(1)).ends_with(':')) {
                return None;
            }
            if !self.is_item(k) && (w.split_whitespace().count() > 6 || self.said(k).ends_with(['.', '!', '?'])) {
                return None;
            }
            k = k.checked_sub(1)?;
        }
        (k != n).then_some(k)
    }

    /// The clauses a quote lies in, only those the title is about when it names any.
    fn about(&self, r: &Range<usize>, title: &str) -> Vec<usize> {
        let all: Vec<usize> = (0..self.pieces.len()).filter(|&i| self.pieces[i].at.start < r.end && r.start < self.pieces[i].at.end).collect();
        best(&terms(title), all, |i| terms(&self.own.s[self.pieces[i].at.clone()]))
    }

    /// What the writer says about the thing in clause `i`: there, before it in the sentence or over its
    /// list, or in words after it that point back.
    fn stance(&self, i: usize, title: &str) -> Sense {
        let n = self.pieces[i].sentence;
        // The last word counts: "a map editor would be nice. No, I don't want that."
        let t = terms(title);
        for (j, p) in self.pieces.iter().enumerate().skip(i + 1) {
            if sense(&p.words) == Sense::Unwanted && ((p.sentence <= n + 1 && (points_back(&p.words) || p.words.contains(" point "))) || shared(&t, &terms(&self.own.s[self.pieces[j].at.clone()])) >= t.len().clamp(1, 2)) {
                return Sense::Unwanted;
            }
        }
        for j in self.sentence(n).rev().filter(|&j| j <= i) {
            match sense(&self.pieces[j].words) {
                Sense::Nothing => {}
                s => return s,
            }
        }
        if let Some(h) = self.heading(n) {
            if let Some(s) = self.sentence(h).map(|j| sense(&self.pieces[j].words)).find(|s| *s != Sense::Nothing) {
                return s;
            }
        }
        for j in self.sentence(n).filter(|&j| j > i) {
            let w = &self.pieces[j].words;
            match sense(w) {
                Sense::Defer => return Sense::Defer,
                Sense::Wish if points_back(w) && w.contains(" would be ") => return Sense::Wish,
                _ => {}
            }
        }
        // "You know what would be cool? A photo mode."
        if n > 0 && self.said(n - 1).ends_with('?') {
            let before = words(self.said(n - 1));
            if before.contains(" what would be ") && wishes(&before) {
                return Sense::Wish;
            }
        }
        let close = |n: usize, most: usize, back: bool| {
            let all = words(self.said(n));
            let v = all.split_whitespace().count();
            defers(&all) && sense(&all) == Sense::Defer && (v <= 5 || (back && v <= most && points_back(&all)))
        };
        if (n + 1 < self.sentences.len() && close(n + 1, 12, true)) || (n > 0 && close(n - 1, 5, false)) {
            return Sense::Defer;
        }
        Sense::Nothing
    }

    /// The sentence only repeats somebody, and the user doesn't take it up in a clause of their own.
    fn repeated(&self, n: usize) -> bool {
        let v: Vec<usize> = self.sentence(n).collect();
        let Some(&by) = v.iter().find(|&&i| told(&self.pieces[i].words)) else { return self.heading(n).is_some_and(|h| self.repeated(h)) };
        let reported = self.own.s[self.pieces[by].at.clone()].trim_end().ends_with(':');
        let here = !reported && v.iter().any(|&i| i != by && !told(&self.pieces[i].words) && has(&self.pieces[i].words, ADOPT) && sense(&self.pieces[i].words) != Sense::Unwanted);
        let next = n + 1 < self.sentences.len() && {
            let w = words(self.said(n + 1));
            points_back(&w) && !told(&w) && has(&w, ADOPT) && sense(&w) != Sense::Unwanted
        };
        !here && !next
    }

    /// "How would a photo mode work?" asks. "What if we had a photo mode?" proposes.
    fn asks(&self, n: usize) -> bool {
        let w = words(self.said(n));
        let b = body(&w);
        let first = b.split(' ').next().unwrap_or("");
        let open = ["what if", "how about", "what about", "do you think we"].iter().any(|p| b.starts_with(p));
        let any = b.starts_with("any idea") || b.starts_with("no idea") || w.contains(" any idea why ") || w.contains(" any idea how ") || w.contains(" any idea what ");
        any || !open && (matches!(first, "what" | "why" | "how" | "who" | "when" | "where" | "which") && (self.said(n).ends_with('?') || !wishes(&w))
            || (self.said(n).ends_with('?') && matches!(first, "did" | "does" | "do" | "is" | "are" | "was" | "were" | "has" | "have")))
    }
}

/// A step of the work at hand. `deferred`: the user puts it off.
fn routine(words: &str, deferred: bool) -> bool {
    if parks(words) {
        return false;
    }
    let b = body(words);
    let mut v = b.split(' ');
    let (verb, next) = (v.next().unwrap_or(""), v.next().unwrap_or(""));
    let run = (RUN_VERBS.contains(&verb) || CHECK_VERBS.contains(&verb)) && (next.is_empty() || THE.contains(&next));
    // "Build a castle some day" is an idea, "build the app" isn't.
    let run = run && !(matches!(verb, "build" | "open" | "start" | "do") && next == "a");
    run || matches!(verb, "explain" | "tell" | "answer" | "clarify" | "summarize" | "summarise") || has(words, CHORES) || (!deferred && (TASK_VERBS.contains(&verb) || (CHANGE_VERBS.contains(&verb) && PRESENT.contains(&next)) || has(words, NOW) || has(words, ORDER))) || has(words, ASKS_TO_KNOW)
}

fn each(text: &str, title: &str, quote: &str, ok: impl Fn(&Text, usize) -> bool) -> bool {
    let t = Text::new(text);
    t.own.find(quote).iter().any(|r| {
        let v = t.about(r, title);
        !v.is_empty() && v.into_iter().all(|i| ok(&t, i))
    })
}

/// The user proposes it: in their own words they want it, or set it aside for later. Not an order for
/// now, a step of the work, a question about it, or somebody else's words.
pub fn proposes(text: &str, title: &str, quote: &str) -> bool {
    each(text, title, quote, |t, i| {
        let p = &t.pieces[i];
        let stance = t.stance(i, title);
        let named = shared(&terms(title), &terms(&p.words)) > 0;
        // The title's words are only there in quotation marks: the wish has to be right beside them.
        let only_quoted = !named && t.own.quoted.iter().any(|q| q.start < p.at.end && p.at.start < q.end);
        matches!(stance, Sense::Wish | Sense::Defer)
            && !(only_quoted && !has(&p.words, ADOPT))
            && !t.repeated(p.sentence)
            && !t.asks(p.sentence)
            && !routine(&p.words, stance == Sense::Defer)
    })
}

/// The user asks for it, to be done or answered: not put off, held, withdrawn, or somebody else's words.
pub fn requests(text: &str, title: &str, quote: &str) -> bool {
    each(text, title, quote, |t, i| {
        let p = &t.pieces[i];
        let n = p.sentence;
        let all = words(t.said(n));
        let mut b = body(&p.words).split(' ');
        let (verb, next) = (b.next().unwrap_or(""), b.next().unwrap_or(""));
        let asks = t.said(n).ends_with('?') || has(&all, ORDER) || wishes(&all) || has(&all, WISH_FOR) || has(&all, &[" need ", " needs "]) || ASK_VERBS.contains(&verb);
        let off = |w: &str| has(w, HELD) || defers(w) || has(w, SEEN_TO);
        // What follows is about it when it points back or is only a few words. "Not before the release though."
        let after = (n + 1..t.sentences.len()).any(|k| {
            let w = words(t.said(k));
            off(&w) && (points_back(&w) || (k == n + 1 && (w.split_whitespace().count() <= 6 || w.starts_with(" not "))))
        });
        asks
            && !matches!(t.stance(i, title), Sense::Unwanted | Sense::Defer)
            && !off(&all)
            && !after
            && !t.repeated(n)
            && !(RUN_VERBS.contains(&verb) && (next.is_empty() || THE.contains(&next)))
    })
}

/// Words too general to tell two subjects apart.
const GENERAL: &[&str] = &["check", "look", "fix", "fixed", "still", "again", "work", "works", "working", "thing", "stuff", "problem", "issue", "bug", "bugs", "please", "gets", "does", "done", "game", "user", "see", "find", "change", "improve", "request", "asked", "nobody", "after", "before", "first", "just", "now", "will", "they", "them", "then"];
/// The words that take something back, which are not about it.
const NEGATING: &[&str] = &["forget", "scrap", "cancel", "drop", "skip", "ditch", "avoid", "actually", "never", "mind", "nevermind", "don't", "doesn't", "do", "longer", "after", "again", "hold", "wait", "put", "park", "bother", "care", "anymore", "really", "think", "said", "whole", "just", "now", "then", "bad", "rid", "though", "ok", "okay", "yes", "sorry"];

fn without(s: &str, drop: &[&str]) -> Vec<String> {
    let drop: Vec<String> = drop.iter().map(|w| super::stem(w)).collect();
    terms(s).into_iter().filter(|w| !drop.contains(w)).collect()
}

fn subject(s: &str) -> Vec<String> {
    let v = without(s, GENERAL);
    if v.is_empty() { terms(s) } else { v }
}

/// `text` is about the very thing the title and quote name, not merely the same corner of the game.
pub fn mentions(text: &str, title: &str, quote: &str) -> bool {
    let want = subject(&format!("{title}\n{quote}"));
    let have = terms(text);
    !want.is_empty() && shared(&want, &have) >= want.len().min(2)
}

/// A later message of the user's takes the thing back, has seen to it, or (`held`) puts it off. `next`:
/// it is their first message after it, so that "never mind" alone is about it.
pub fn takes_back(text: &str, title: &str, quote: &str, next: bool, held: bool) -> bool {
    let t = Text::new(text);
    let want = subject(title);
    t.pieces.iter().enumerate().any(|(i, p)| {
        let turned = sense(&p.words) == Sense::Unwanted;
        if !(turned || has(&p.words, SEEN_TO) || (held && (defers(&p.words) || has(&p.words, HELD)))) {
            return false;
        }
        let said = t.own.s[p.at.clone()].to_string();
        // "Forget fishing": all it names is in the title, although not all of the title is in it.
        let rest = without(&said, NEGATING);
        let plainly = turned && (has(&p.words, UNWANTED) || [" forget ", " drop ", " skip ", " scrap ", " cancel ", " ditch ", " no "].iter().any(|w| p.words.starts_with(w)));
        let alone = has(&p.words, &[" never mind ", " nevermind ", " forget it ", " forget that ", " forget this ", " scrap that ", " drop that ", " cancel that ", " dont want that ", " dont want it ", " dont do that ", " dont do it "]) || has(&p.words, SEEN_TO) || (held && (defers(&p.words) || has(&p.words, HELD)));
        shared(&want, &terms(&said)) >= want.len().clamp(1, 2)
            || mentions(&said, title, quote)
            || (plainly && !rest.is_empty() && shared(&rest, &want) == rest.len())
            || (next && i < 2 && alone && points_back(&p.words) && rest.is_empty())
    })
}

/// It isn't settled, whatever else the sentence says.
const OPEN: &[&str] = &[
    " still ", " later ", " pending ", " todo ", " to do ", " working on ", " looking into ", " look into ", " look at ", " cant ", " couldnt ", " havent ", " hasnt ", " hadnt ", " have not ", " has not ", " not fixed ", " isnt fixed ", " not done ", " isnt done ", " not solved ", " unresolved ", " unsolved ", " unfixed ", " on hold ",
    " waiting ", " blocked ", " need to ", " needs to ", " next ", " might ", " could be ", " may be ", " probably ", " perhaps ", " maybe ", " dont know ", " not sure ", " unclear ", " doesnt work ", " didnt work ", " dont work ", " isnt working ", " not working ", " doesnt save ", " doesnt load ", " doesnt keep ", " isnt saved ", " not saved ", " isnt there ",
    " didnt get to ", " didnt fix ", " didnt help ", " wasnt fixed ", " nobody ", " no one ", " should ", " would ", " please ", " tomorrow ", " forgot ", " forgotten ", " remains ", " remain ", " broken ", " gone ", " never ", " let me ", " checking ", " investigating ", " started ", " unfortunately ", " if ", " once ", " until ",
];
/// It does what it should again.
const FIXED: &[&str] = &["fixed", "solved", "resolved", "corrected", "patched"];
/// Before one of those it is a statement: "I fixed", "is fixed". Not "the fixed savegame", "get it fixed".
const STATES: &[&str] = &["i", "we", "ive", "weve", "is", "are", "was", "were", "been", "got", "have", "has", "now", "already", "finally", "just"];
/// Why it happened.
const CAUSE: &[&str] = &[" because ", " caused by ", " due to "];
const NEGATION: &[&str] = &["not", "isnt", "wasnt", "arent", "werent", "never", "no", "longer", "nothing", "hasnt", "havent", "dont", "doesnt", "didnt", "cant", "hardly", "barely", "almost", "nearly", "half", "partly", "nobody", "without"];
/// Asks for it, hopes for it, doubts it, or tells of a time when it was so.
const UNPROVEN: &[&str] = &[
    " want ", " make sure ", " ensure ", " expect ", " expected ", " hope ", " wish ", " id like ", " id love ", " get ", " need ", " verify ", " check ", " supposed ", " says ", " claims ", " think ", " believe ", " assume ", " seems ", " seem ", " looks like ", " apparently ", " how ", " whether ", " since ", " when ",
    " while ", " although ", " unless ", " until ", " before ", " after i ", " after we ", " after you ", " only ", " sometimes ", " except ", " used to ", " as if ",
    // Some trouble there, not this one.
    " a bug ", " a problem ", " an issue ", " bugs ", " problems ", " issues ",
];
/// Words that add nothing to what a clause is about, so they name no other thing.
const NEUTRAL: &[&str] = &[
    "been", "were", "being", "than", "which", "very", "here", "where", "your", "their", "am", "did", "got", "thanks", "thank", "great", "nice", "yes", "hi", "hey", "ok", "okay", "good", "today", "yesterday", "finally", "correctly", "properly", "completely", "fully", "always", "already", "myself", "me", "again", "longer", "anymore",
    "more", "never", "mind", "nevermind", "forget", "cancel", "skip", "drop", "scrap", "bother", "needed", "important", "care", "worth", "leave", "keeps", "keep", "saves", "stores", "remembers", "survives", "fine", "solved", "resolved", "corrected", "patched", "ive", "weve", "im", "dont", "doesnt", "didnt", "isnt", "wasnt", "arent",
    "actually", "well", "so", "case", "cause", "caused", "because", "due", "really", "just", "don", "doesn", "itself", "still", "even", "right", "why", "losing", "whole", "entire", "confirmed", "said", "works", "working", "fixed", "fix", "still", "again", "after", "before", "first", "now", "they", "them", "then", "please", "problem", "issue", "bug", "gets", "does", "done", "game",
];
/// Kinds of the same trouble: something that ought to be there isn't.
const LOSS: &[&str] = &["lose", "losing", "lost", "loss", "drop", "forget", "missing", "disappear", "vanish", "gone", "empty"];

/// What a card is about, and what would settle it.
struct Issue {
    /// The words that name its subject.
    core: Vec<String>,
    /// Every word of its title and quote.
    all: Vec<String>,
    /// It is about something that gets lost.
    loss: bool,
    /// It asks for the reason, so that the reason is an answer.
    why: bool,
}

fn stems(list: &[&str]) -> Vec<String> {
    list.iter().map(|w| super::stem(w)).collect()
}

impl Issue {
    fn new(title: &str, quote: &str) -> Self {
        let both = format!("{title}\n{quote}");
        let (all, loss) = (terms(&both), stems(LOSS));
        let trouble = |w: &String| loss.contains(w) || fails(w);
        let mut core: Vec<String> = without(&both, GENERAL).into_iter().filter(|w| !trouble(w)).collect();
        // One word, as in "Savegame bug", names no issue. All of the title does.
        if core.len() < 2 {
            core = terms(title);
        }
        let w = words(&both);
        Issue { loss: all.iter().any(|w| loss.contains(w)), why: has(&w, &[" why ", " reason ", " cause ", " how come "]), core, all }
    }

    /// The clause is about this and nothing else: it names enough of the subject, and no word in it is
    /// about another thing. "The quest log icon in the savegame menu" is not the quest log in the savegame.
    fn is_all(&self, clause: &str, least: usize) -> bool {
        shared(&self.core, &terms(clause)) >= self.core.len().min(least) && self.nothing_else(clause)
    }

    fn nothing_else(&self, clause: &str) -> bool {
        let skip = stems(NEUTRAL);
        let loss = stems(LOSS);
        terms(clause).iter().all(|w| skip.contains(w) || self.all.contains(w) || (self.loss && loss.contains(w)))
    }

    /// The clause says that the trouble is over, whatever it is about.
    fn over(&self, clause: &str) -> bool {
        let v: Vec<&str> = clause.split_whitespace().collect();
        let negated = |i: usize| v[i.saturating_sub(3)..i].iter().any(|w| NEGATION.contains(w));
        let known = |w: &str| self.all.contains(&super::stem(w)) && fails(&super::stem(w));
        let lost = |s: &[&str]| s.iter().any(|w| known(w) || (self.loss && stems(LOSS).contains(&super::stem(w))));
        let again = has(clause, &[" now ", " again ", " correctly ", " properly "]);
        v.iter().enumerate().any(|(i, w)| {
            let next = &v[i + 1..];
            let before = i.checked_sub(1).map(|i| v[i]);
            (FIXED.contains(w) && !negated(i) && before.is_none_or(|b| STATES.contains(&b)))
                || (*w == "works" && !negated(i) && !fails(clause))
                || (matches!(*w, "fine" | "working") && !negated(i) && !fails(clause) && before.is_some_and(|b| matches!(b, "is" | "are" | "now")))
                // This speaks of loss, and only settles that.
                || (self.loss && again && matches!(*w, "keeps" | "saves" | "stores" | "remembers") && !negated(i) && !next.first().is_some_and(|n| n.ends_with("ing")) && !fails(&next.join(" ")))
                || (*w == "no" && next.first() == Some(&"longer") && lost(&next[1..next.len().min(3)]))
                || (matches!(*w, "doesnt" | "dont" | "isnt" | "arent") && lost(&next[..next.len().min(2)]) && has(clause, &[" anymore ", " any more ", " now "]))
        })
    }
}

/// The quoted words settle this very card. One clause has to say both: what the card is about, with
/// nothing else in it, and that this is over, or for the user that they no longer want it. Sharing words
/// with the card isn't enough, and neither is a cancellation in the clause next to it. A plan, a doubt,
/// thanks, a question or anything else that isn't clear settles nothing.
pub fn settles(text: &str, quote: &str, card: &str, evidence: &str, by_user: bool) -> bool {
    let t = Text::new(text);
    let issue = Issue::new(card, evidence);
    let settled = |i: usize| {
        let p = &t.pieces[i];
        let n = p.sentence;
        let said = t.said(n);
        let w = words(said);
        if said.ends_with('?') || t.asks(n) || told(&w) {
            return false;
        }
        let raw = format!(" {} ", said.replace(',', " , "));
        // "The savegame lost the quest log because …": the subject is before the reason.
        let cause = CAUSE.iter().filter_map(|c| p.words.find(c)).min();
        let mut clause = cause.map_or(p.words.clone(), |at| format!("{} ", &p.words[..at]));
        // Whom it is for isn't what it is about.
        for name in t.own.s[p.at.clone()].split_whitespace().filter(|w| w.starts_with('@')) {
            clause = clause.replacen(&words(name), " ", 1);
        }
        // "The savegame quest log, I fixed it": the clause before it names it.
        let names = |least: usize| {
            issue.is_all(&clause, least)
                || (clause.split_whitespace().any(|w| PRONOUNS.contains(&w)) && shared(&issue.core, &terms(&clause)) == 0 && issue.nothing_else(&clause)
                    && i > 0 && t.pieces[i - 1].sentence == n && issue.is_all(&t.pieces[i - 1].words, least))
        };
        let dropped = has(&clause, WITHDRAWN) || [" forget ", " skip ", " drop ", " cancel ", " scrap "].iter().any(|s| clause.starts_with(s));
        if by_user && dropped {
            return names(2) && !defers(&w) && !raw.contains(" for now") && !has(&w, &[" still ", " again ", " every time ", " please ", " until "]);
        }
        let open = has(&w, OPEN) || has(&w, UNPROVEN) || has(&raw, &[" i'll ", " we'll ", " i will ", " we will ", " it'll ", " will be ", " going to ", " yet ", " i can "]);
        // Another clause has trouble to tell of, other than what it was: "…, it was a missing field".
        let trouble = t.sentence(n).filter(|&j| j != i).any(|j| {
            let w = &t.pieces[j].words;
            fails(w) && !issue.over(w) && !(j > i && [" it was ", " that was ", " this was ", " the cause ", " the reason ", " because "].iter().any(|s| w.starts_with(s))) && !(j + 1 == i && issue.is_all(w, 3))
        });
        let why = !by_user && issue.why && cause.is_some() && !has(&clause, &[" not ", " no "]);
        let mine = by_user && has(&clause, SEEN_TO);
        names(3) && !open && !trouble && (issue.over(&clause) || why || mine)
    };
    // The same message takes it back again: "… After a reload the savegame loses the quest log."
    let doubted = |n: usize| (n + 1..t.sentences.len()).any(|k| {
        let w = words(t.said(k));
        let about = shared(&issue.core, &terms(&w)) >= issue.core.len().min(2) || (k == n + 1 && w.split_whitespace().any(|w| PRONOUNS.contains(&w)));
        about && !has(&w, &[" let me know ", " tell me "]) && (t.said(k).ends_with('?') || has(&w, OPEN) || has(&w, NEGATION_OF_IT) || (fails(&w) && !issue.over(&w) && !has(&w, &[" was ", " were "])))
    });
    t.own.find(quote).iter().any(|r| (0..t.pieces.len()).any(|i| t.pieces[i].at.start < r.end && r.start < t.pieces[i].at.end && settled(i) && !doubted(t.pieces[i].sentence)))
}

const NEGATION_OF_IT: &[&str] = &[" isnt true ", " not true ", " not really ", " isnt so ", " not fixed ", " isnt fixed ", " wasnt fixed "];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wish_or_something_put_off_is_a_proposal() {
        for (t, title, q) in [
            ("Later we should add a fishing minigame by the river.", "Fishing minigame", "we should add a fishing minigame"),
            ("Some day add a fishing minigame", "Fishing minigame", "add a fishing minigame"),
            ("I also want a map editor for players.", "Map editor", "I also want a map editor"),
            ("Add a mode called 'zen mode' some day", "Zen mode", "Add a mode called 'zen mode'"),
            ("Not now, but I want a photo mode at some point. And maybe a map editor for players.", "Map editor", "a map editor for players"),
            ("Later:\n- photo mode for players\n- map editor", "Photo mode", "photo mode for players"),
            ("Ideas:\n1. photo mode for players\n2. map editor", "Map editor", "2. map editor"),
            ("A photo mode for players. Park that please.", "Photo mode", "A photo mode for players"),
            ("I don't want to forget the photo mode for players", "Photo mode", "the photo mode for players"),
            ("I don't want the photo mode now, but keep it in mind", "Photo mode", "the photo mode"),
            ("Do you think we could add a photo mode later?", "Photo mode", "we could add a photo mode"),
            ("What if players could build a castle?", "Build a castle", "players could build a castle"),
            ("I don't want a map editor, but a photo mode would be nice", "Photo mode", "a photo mode would be nice"),
            ("You suggested to add a fishing minigame, let's park that for later", "Fishing minigame", "add a fishing minigame"),
            ("It'd be cool to have a photo mode", "Photo mode", "cool to have a photo mode"),
            ("Later we should add a setting so you don't have to hold the button", "Setting to not hold the button", "add a setting so you don't have to hold the button"),
            ("Later:\n1) photo mode for players\n2) map editor", "Map editor", "2) map editor"),
            ("Later:\nphoto mode for players\nmap editor", "Map editor", "map editor"),
            ("I want a peaceful mode where monsters don't attack anymore", "Peaceful mode", "I want a peaceful mode"),
            ("Later we should get rid of the loading screens", "Remove loading screens", "get rid of the loading screens"),
            ("Some day I want the AI to write its own quests", "AI writes its own quests", "the AI to write its own quests"),
            ("You know what would be cool? A photo mode with filters.", "Photo mode with filters", "A photo mode with filters"),
            ("We could build a park for the villagers some day", "Park for villagers", "build a park for the villagers"),
            ("Park a photo mode for players", "Photo mode", "a photo mode for players"),
            ("I'd love a day/night cycle some day", "Day/night cycle", "a day/night cycle"),
            ("Later I want pets, mounts, and a photo mode", "Photo mode", "pets, mounts, and a photo mode"),
            ("Fix the flickering lamps later", "Flickering lamps", "Fix the flickering lamps"),
        ] {
            assert!(proposes(t, title, q), "{t}");
        }
    }

    #[test]
    fn a_quoted_or_reported_suggestion_is_not_the_users_proposal() {
        for t in [
            "You wrote \"add a fishing minigame\", why?", "'add a fishing minigame' - what is that?", "What is `add a fishing minigame`?", "«add a fishing minigame»?", "“Add a fishing minigame”?",
            "You suggested to add a fishing minigame. Why?", "The worker said to add a fishing minigame?", "You suggested to add a fishing minigame later.", "You said we should add a fishing minigame some day.",
            "The assistant thinks we should add a fishing minigame later", "Claude's idea was to add a fishing minigame later", "You wrote:\nLater we should add a fishing minigame\n\nWhy?", "The coordinator said: later add a fishing minigame", "**Claude:** later we should add a fishing minigame",
            "According to the plan we could add a fishing minigame later", "Later add a fishing minigame, you said. Why?", "\"Later we should add a fishing minigame", "Explain \"add a fishing minigame\" to me, maybe later",
            "You suggested: later we could add a fishing minigame, I like it?", "Your third suggestion was that we should add a fishing minigame", "You brought up that we could add a fishing minigame later", "Reviewer feedback: we should add a fishing minigame",
            "Feedback from Codex: we should add a fishing minigame", "Here's Codex's review:\nLater we should add a fishing minigame", "You wrote:\n\nLater we should add a fishing minigame\n\nWhy?",
        ] {
            for q in ["add a fishing minigame", "\"add a fishing minigame\"", t] {
                assert!(!proposes(t, "Fishing minigame", q), "{t} / {q}");
            }
        }
        // The quote may reach past the quotation marks. What they hold is still not the user's.
        assert!(!proposes("Later explain what \"add a fishing minigame\" means", "Fishing minigame", "explain what \"add a fishing minigame\" means") );
        assert!(!proposes("What does \"fishing minigame later\" mean?", "Fishing minigame", "What does \"fishing minigame later\" mean"));
    }

    #[test]
    fn routine_work_is_not_an_idea() {
        for (t, title, q) in [
            ("Run the tests again later", "Run the tests", "Run the tests again"),
            ("We should run the tests and push", "Run the tests", "We should run the tests"),
            ("I want you to add shadows to the lamps", "Lamp shadows", "add shadows to the lamps"),
            ("Please add a fishing minigame by the river", "Fishing minigame", "add a fishing minigame"),
            ("Add a fishing minigame by the river", "Fishing minigame", "Add a fishing minigame"),
            ("I want the lamps fixed now", "Fix lamps", "I want the lamps fixed"),
            ("We should fix the flickering lamps", "Flickering lamps", "fix the flickering lamps"),
            ("Maybe commit it and open a pull request", "Open a pull request", "commit it and open a pull request"),
            ("Later merge the lamp branch", "Merge lamp branch", "merge the lamp branch"),
            ("I want to know why the lamps flicker", "Lamps flicker", "why the lamps flicker"),
            ("How hard would a photo mode be later?", "Photo mode", "a photo mode be later"),
            ("Any idea why the lamps flicker?", "Lamps flicker", "why the lamps flicker"),
            ("Two seconds later the game crashes at the river", "Game crashes at the river", "the game crashes at the river"),
            ("I think we should merge the lamp branch", "Merge the lamp branch", "we should merge the lamp branch"),
            ("Save this to the design docs", "Save to the design docs", "Save this to the design docs"),
            ("Can we make the button blue?", "Blue button", "make the button blue"),
            ("Let's add shadows to the lamps", "Lamp shadows", "add shadows to the lamps"),
            ("The button should have a border", "Button border", "The button should have a border"),
            ("Remember that we use tabs in shader files", "Tabs in shader files", "we use tabs in shader files"),
            ("Make the park bigger", "Bigger park", "Make the park bigger"),
            ("I want the button blue", "Blue button", "I want the button blue"),
            ("Don't forget to add shadows to the lamps", "Lamp shadows", "add shadows to the lamps"),
            ("The lamps flicker for some time after loading", "Lamps flicker", "The lamps flicker for some time"),
            ("Keep in mind that the server runs on port 8080", "Server on port 8080", "the server runs on port 8080"),
            ("Maybe the lamps are broken", "Broken lamps", "Maybe the lamps are broken"),
            ("The game eventually crashes in the harbor", "Crashes in the harbor", "eventually crashes in the harbor"),
            ("One day later the shop is empty", "Empty shop", "the shop is empty"),
            ("We might have lost the lamp settings", "Lamp settings", "lost the lamp settings"),
            ("Later we should add:\n- photo mode\n- map editor\n\nNow fix the flickering lamps", "Flickering lamps", "fix the flickering lamps"),
            ("Later we should add:\n- photo mode\n- map editor\n\nMake the lamps brighter", "Brighter lamps", "Make the lamps brighter"),
            ("Later we should add:\n- photo mode\n- map editor\nThe lamps are too dark", "Lamps too dark", "The lamps are too dark"),
            ("Later we should add:\nphoto mode\nmap editor\n\nThe lamps are too dark", "Lamps too dark", "The lamps are too dark"),
            ("Can you check the lamps?", "Check the lamps", "check the lamps"),
        ] {
            assert!(!proposes(t, title, q), "{t}");
        }
    }

    #[test]
    fn what_the_user_does_not_want_is_no_idea() {
        for (t, q) in [
            ("I don't want a photo mode", "I don't want a photo mode"), ("I don’t want a photo mode, maybe later a map", "a photo mode"), ("We shouldn't add a photo mode some day", "add a photo mode"),
            ("No photo mode please, not even later", "photo mode please"), ("A photo mode would be nice, but we don't need it", "A photo mode would be nice"), ("Maybe a photo mode. No, forget it.", "Maybe a photo mode"),
            ("Later we could add a photo mode. Actually, I don't want a photo mode.", "we could add a photo mode"), ("I never wanted a photo mode later", "a photo mode later"), ("Maybe a map editor instead of a photo mode", "a photo mode"),
            ("I'm not sure we should add a photo mode", "we should add a photo mode"), ("I doubt we should add a photo mode", "we should add a photo mode"), ("We should avoid a photo mode", "We should avoid a photo mode"),
            ("I was thinking that we don't need a photo mode", "we don't need a photo mode"), ("Maybe that photo mode isn't needed", "Maybe that photo mode"), ("I'm thinking that a photo mode is a bad idea", "a photo mode is a bad idea"),
            ("Later I realised that we don't need a photo mode", "we don't need a photo mode"), ("I don't see why we should add a photo mode", "we should add a photo mode"), ("I'd rather we didn't add a photo mode later", "add a photo mode later"),
            ("Let's leave out the photo mode, maybe in the sequel", "the photo mode"), ("We could add a photo mode, but I don't see the point", "We could add a photo mode"),
            ("We could add a photo mode, but it isn't worth it", "We could add a photo mode"), ("We could add a photo mode. Nah.", "We could add a photo mode"),
            ("I want a map editor but no photo mode", "I want a map editor but no photo mode"), ("Not wanted:\n- photo mode for players\n- maps", "photo mode for players"), ("A photo mode is a bad idea", "A photo mode is a bad idea"),
        ] {
            assert!(!proposes(t, "Photo mode", q), "{t}");
        }
        assert!(proposes("I want a map editor but no photo mode", "Map editor", "I want a map editor but no photo mode"));
        assert!(takes_back("Forget the photo mode after all", "Photo mode", "maybe a photo mode", false, false) && takes_back("Never mind.", "Photo mode", "maybe a photo mode", true, false));
        assert!(takes_back("Forget fishing.", "Fishing minigame", "add a fishing minigame", false, false));
        for t in ["I was thinking that we don't need a photo mode", "Later I realised that we don't need a photo mode"] {
            assert!(takes_back(t, "Photo mode", "maybe a photo mode", false, false), "{t}");
        }
        for t in ["Don't add a debug mode to the build", "Not the map, the minimap is too dark", "No need.", "No, the lamps."] {
            assert!(!takes_back(t, "Photo mode for the map", "a photo mode for the map", true, false), "{t}");
        }
        assert!(!takes_back("I don't want the lamps to flicker", "Photo mode", "maybe a photo mode", true, false));
    }

    #[test]
    fn a_request_that_is_put_off_or_held_is_not_open() {
        const Q: &str = "check why the savegame loses the quest log";
        let r = |t: &str| requests(t, "Quest log lost in savegame", Q);
        assert!(r("Please check why the savegame loses the quest log.") && r("Hi. Can you check why the savegame loses the quest log? The lamps are fine."));
        for t in ["Please check why the savegame loses the quest log later.", "Hold off for now, then check why the savegame loses the quest log.", "Once the lamps are done, check why the savegame loses the quest log.",
            "Please check why the savegame loses the quest log. No rush, do it later.", "Please check why the savegame loses the quest log. Wait with that until Friday.", "You said to check why the savegame loses the quest log.",
            "Please check why the savegame loses the quest log. Actually, I'll do it myself.", "Please check why the savegame loses the quest log. Not before the release though.", "Please check why the savegame loses the quest log. It isn't urgent.",
            "Please check why the savegame loses the quest log. Found it already.", "Please check why the savegame loses the quest log. That can sit for a while.", "Low priority: check why the savegame loses the quest log.",
            "Don't check why the savegame loses the quest log."] {
            assert!(!r(t), "{t}");
        }
        assert!(!requests("Run the tests for the savegame", "Savegame tests", "Run the tests for the savegame"));
        assert!(takes_back("Put the quest log on hold", "Quest log lost in savegame", Q, false, true) && !takes_back("Put the lamps on hold", "Quest log lost in savegame", Q, false, true));
    }

    #[test]
    fn only_words_about_the_card_settle_it() {
        let s = |t: &str, q: &str, user| settles(t, q, "Quest log lost in savegame", "check why the savegame loses the quest log", user);
        assert!(s("The savegame keeps the quest log now, it was a missing field.", "keeps the quest log now", false));
        assert!(s("Never mind the quest log, that was my mistake.", "Never mind the quest log", true) && s("Thanks, the quest log in the savegame works.", "the quest log in the savegame works", true));
        for t in ["The savegame doesn't lose the quest log anymore.", "The savegame lost the quest log because the loader didn't read that field.", "The savegame keeps the quest log again.", "The savegame no longer loses the quest log."] {
            assert!(s(t, t, false), "{t}");
        }
        for t in ["The quest log is fine in the savegame now, I checked.", "I fixed the quest log in the savegame.", "We don't need the quest log in the savegame."] {
            assert!(s(t, t, true), "{t}");
        }
        for t in ["I added logging to the savegame code to catch the lost quest log.", "I found where the savegame writes the quest log.", "The savegame now has the quest log problem on Linux too.", "I found no reason for the lost quest log in the savegame.", "I added a quest log icon to the savegame menu.",
            "The savegame keeps losing the quest log.", "The savegame quest log isn't fine.", "The savegame is almost done writing, the quest log is empty.", "I forgot to check the quest log in the savegame.", "The savegame quest log bug remains.", "Let me check the quest log in the savegame.", "I'm investigating the quest log in the savegame.", "The savegame loses the quest log.", "The quest log is missing from the savegame now.", "The quest log in the savegame doesn't work anymore.", "The savegame now loses the quest log.",
            "The lamps are fixed now.", "The savegame loads faster now.", "I'll look at the quest log in the savegame.", "The quest log in the savegame isn't fixed yet.", "Is the quest log in the savegame fixed?", "Still working on the quest log in the savegame.",
            "The lamps are fixed. I haven't looked at the quest log."] {
            assert!(!s(t, t, false), "{t}");
        }
        for t in ["The savegame keeps losing the quest log.", "The savegames drop the quest log every time I load.", "Don't drop the quest log from the savegame!", "The savegame keeps dropping the quest log.", "The savegame quest log isn't fine.", "Thanks, but the quest log is gone from the savegame.", "The quest log never works after loading a savegame.", "The quest log in the savegame was never fixed.", "I don't want the savegame to lose the quest log.", "What about the quest log in the savegame?", "The savegame still loses the quest log.", "Never mind the lamps.", "Please fix the quest log in the savegame."] {
            assert!(!s(t, t, true), "{t}");
        }
        assert!(!s("The lamps are fixed. The savegame keeps the quest log now.", "The lamps are fixed", false), "the quoted part itself");
    }

    #[test]
    fn sharing_words_with_a_card_does_not_settle_it() {
        let s = |t: &str, user| settles(t, t, "Quest log lost in savegame", "check why the savegame loses the quest log", user);
        let either = [
            // Another thing in the same corner of the game.
            "I fixed the quest log icon in the savegame menu.", "The quest log font in the savegame screen is fixed.", "The quest log icon is fixed in the savegame.", "Fixed the savegame quest log font.", "The savegame keeps the quest log font now.", "The savegame keeps the quest log icon now.",
            "The quest log works.", "The quest log is fixed.", "The savegame works again.", "The savegame doesn't lose the lamps anymore, and the quest log is fixed.", "The savegame is fixed, the quest log has a new icon.",
            // It is reported, or asked for, anew.
            "The savegame loses the quest log.", "The savegame lost the quest log again.", "The savegame quest log is lost now.", "The savegame quest log works, but it is empty.", "The savegame quest log is fixed, but it still gets lost.", "The savegame quest log is fixed. After a reload it is gone.", "The savegame quest log is not fixed.",
            "Please get the savegame quest log fixed.", "I want the savegame quest log fixed.", "Make sure the savegame keeps the quest log now.", "Is the savegame quest log fixed now?", "The savegame quest log should be fixed.", "I hope the savegame quest log is fixed.", "Can you check whether the savegame quest log is fixed?", "The savegame quest log is fixed. Is it?",
            // Something else is called off beside it.
            "Forget the lamps, the savegame loses the quest log.", "Never mind the lamps, check the quest log in the savegame.", "The savegame loses the quest log, never mind the lamps.", "Skip the icon and look at the quest log in the savegame.", "Cancel the font change, the quest log in the savegame matters more.", "We don't need the icon, the savegame lost the quest log.",
            "Never mind the quest log icon.", "Never mind the quest log font in the savegame menu.", "Drop the quest log icon from the savegame screen.",
            // Nobody can tell.
            "The savegame quest log is fixed sometimes.", "I think the savegame quest log is fixed.", "Something in the savegame quest log is fixed for Linux.", "The savegame used to keep the quest log.", "Quest log savegame tests are fixed.", "I fixed the look of the savegame quest log.", "I fixed a bug in the savegame quest log.", "The savegame quest log text is now the right colour and fixed.", "The quest log in the savegame is fine on Windows.",
            "The savegame quest log was fixed in March but broke since.", "The savegame quest log isn't lost now, it's corrupted.", "The savegame doesn't lose the lamps now, but the quest log.", "Forget it, the savegame loses the quest log.", "The savegame saves the quest log twice now.",
        ];
        for t in either {
            assert!(!s(t, false) && !s(t, true), "{t}");
        }
        assert!(!s("The savegame lost the quest log because nobody checked, and it still does.", false));
        for t in ["I fixed the quest log in the savegame.", "The savegame keeps the quest log now.", "The savegame no longer loses the quest log.", "The savegame doesn't lose the quest log anymore.", "The quest log lost in the savegame is fixed.", "The lamps are done, and the savegame quest log is fixed.", "The savegame quest log is fixed now, it was a missing field."] {
            assert!(s(t, false) && s(t, true), "{t}");
        }
        assert!(s("The savegame loses the quest log because the loader skips that field.", false), "the reason was asked for");
        for t in ["Never mind the quest log in the savegame.", "Forget about the quest log in the savegame, make the lamps brighter.", "@reviewer never mind the quest log, I fixed it myself"] {
            assert!(s(t, true), "{t}");
        }
        let crash = |t: &str| settles(t, t, "Harbor map crashes", "look at why the harbor map crashes", false);
        assert!(crash("The harbor map no longer crashes.") && crash("The harbor map doesn't crash anymore.") && !crash("The harbor map music is fixed.") && !crash("The harbor map crashes again."));
        // A reason is no answer to a request to repair it.
        assert!(!settles("The savegame loses the quest log because a field is missing.", "The savegame loses the quest log", "Quest log lost in savegame", "fix the savegame, it loses the quest log", false));
    }
}
