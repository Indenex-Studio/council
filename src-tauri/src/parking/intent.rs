//! What a message says about the words a card rests on: that its writer wants the thing, puts it off,
//! doesn't want it, or only repeats what somebody else said. Plain word lists, read clause by clause.
//! Nothing here has to recognise every idea. A sentence it can't place makes no card, and the user can
//! always save it by hand.

use super::{alike, own_words, shared, terms, Plain, GAP};
use std::ops::Range;

/// "Not now" in other words, and negations that mean the opposite. Read before everything else.
const REPLACED: &[(&str, &str)] = &[
    (" dont want to forget ", " remember "), (" do not want to forget ", " remember "), (" dont forget ", " remember "), (" do not forget ", " remember "),
    (" shouldnt forget ", " remember "), (" dont want to lose ", " remember "), (" dont lose ", " remember "), (" never forget ", " remember "),
    (" not right now ", " later "), (" not now ", " later "), (" not yet ", " later "), (" not today ", " later "), (" not this week ", " later "),
    (" no rush ", " later "), (" no hurry ", " later "), (" not urgent ", " later "), (" why not ", " maybe "), (" why dont we ", " maybe we "), (" for now ", " "),
    (" do not ", " dont "), (" does not ", " doesnt "), (" should not ", " shouldnt "), (" will not ", " wont "), (" can not ", " cant "), (" cannot ", " cant "),
    (" i would ", " id "), (" we would ", " wed "), (" let us ", " lets "),
];
/// Put off, or set aside to come back to.
const DEFER: &[&str] = &[
    " later ", " park ", " parking lot ", " some day ", " someday ", " one day ", " at some point ", " eventually ", " in the future ", " in future ", " down the road ", " down the line ",
    " next version ", " next release ", " next update ", " after release ", " after the release ", " after launch ", " after the launch ", " backlog ", " another time ", " another day ", " sometime ", " some time ",
    " when we have time ", " when i have time ", " when theres time ", " if theres time ", " if we have time ", " long term ", " nice to have ", " wishlist ", " wish list ", " remember ", " keep in mind ",
    " save that ", " save this ", " save it ", " sequel ",
];
/// The user's own wish or idea.
const WISH: &[&str] = &[
    " i want ", " i also want ", " i still want ", " we want ", " id like ", " id also like ", " id love ", " id also love ", " wed like ", " wed love ", " i wish ", " i would like ", " we should ", " we could ", " we might ", " could we ", " can we ", " should we ",
    " would be nice ", " would be cool ", " would be great ", " would be fun ", " would be good ", " would be neat ", " would be awesome ", " would be amazing ", " would be lovely ", " would be really ", " would be so ",
    " what if ", " how about ", " what about ", " maybe ", " perhaps ", " idea ", " ideas ", " i was thinking ", " ive been thinking ", " im thinking ", " i propose ", " i suggest ", " id suggest ", " id propose ", " my suggestion ", " my proposal ",
    " wouldnt it be ", " shouldnt we ", " couldnt we ", " players should ", " players could ", " lets have ", " lets add ", " should have ", " could have ", " there should be ", " there could be ", " imagine ", " it should ", " it could ",
];
/// The user takes up something that was said.
const ADOPT: &[&str] = &[
    " i like ", " i love ", " i want ", " i also want ", " id like ", " id love ", " i agree ", " lets ", " park ", " keep that ", " keep it ", " keep this ", " save that ", " save it ", " save this ", " remember ", " good idea ",
    " great idea ", " nice idea ", " we should ", " for later ", " do that later ", " do it later ", " add it later ", " add that later ",
];
const UNWANTED: &[&str] = &[
    " dont want ", " doesnt want ", " didnt want ", " never wanted ", " never want ", " dont need ", " doesnt need ", " no longer want ", " no longer need ", " no longer needed ", " dont like ", " didnt like ", " dont add ", " dont do ", " dont build ",
    " dont make ", " dont implement ", " dont include ", " dont have to ", " dont bother ", " dont park ", " dont save ", " dont think we ", " dont think i ", " dont think it ", " dont think that ", " dont think this ", " dont really want ", " we shouldnt ", " you shouldnt ",
    " there shouldnt ", " it shouldnt ", " should never ", " must never ", " we wont ", " i wont ", " im not going to ", " were not going to ", " we are not going to ", " i hate ", " dont care ", " not interested ", " no interest ", " rather not ",
    " not worth ", " bad idea ", " terrible idea ", " stupid idea ", " not a good idea ", " not a fan ", " forget about ", " forget it ", " forget that ", " forget the ", " forget this ", " never mind ", " nevermind ", " no need ", " get rid of ", " im against ",
    " i am against ", " isnt needed ", " not needed ", " unnecessary ", " overkill ", " out of scope ", " scrap that ", " scrap the ", " scrap it ", " cancel that ", " cancel the ", " cancel it ", " drop that idea ", " drop the idea ", " no thanks ", " wouldnt want ",
    " wouldnt add ", " nobody wants ", " not add ", " not have ", " not want ", " anymore ", " any more ",
];
/// As [UNWANTED], where a clause starts with it.
const UNWANTED_START: &[&str] = &[" no ", " not ", " never ", " without ", " instead of ", " rather than ", " skip ", " drop ", " forget ", " scrap ", " cancel ", " ditch ", " lose "];
/// Waiting for something, by the user's word.
const HELD: &[&str] = &[
    " hold ", " on hold ", " hold off ", " wait ", " waiting ", " until ", " once ", " postpone ", " postponed ", " pause ", " paused ", " blocked ", " on ice ", " afterwards ", " when youre ", " when you are ", " when thats ", " before you start ", " after that ", " after this ",
    " tomorrow ", " next week ", " next month ", " after you ", " queue ", " queued ",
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
    "please", "and", "also", "then", "so", "ok", "okay", "yes", "now", "later", "next", "first", "maybe", "perhaps", "afterwards", "eventually", "someday", "hey", "great", "thanks", "good", "well", "still", "just", "but", "actually", "oh", "hm", "hmm", "remember", "to", "park",
];
const OPENING: &[&str] = &[
    "we should", "you should", "we need to", "you need to", "we have to", "we must", "we could", "we can", "i want you to", "id like you to", "i need you to", "i would like you to", "i want to", "we want to", "id like to", "id love to", "can you", "could you", "would you", "will you", "make sure to",
    "make sure you", "could we", "can we", "should we", "it would be nice to", "it would be good to", "it would be great to", "some day", "at some point", "in the future", "one day", "i also want to", "we might", "lets",
];
/// Running the work, whenever it is to happen.
const RUN_VERBS: &[&str] = &["run", "rerun", "commit", "push", "merge", "rebase", "deploy", "restart", "recheck", "retest", "rebuild", "typecheck", "revert", "squash", "publish", "continue", "proceed", "resume", "finish"];
/// The same, when it is about what is already there.
const CHECK_VERBS: &[&str] = &["test", "check", "review", "verify", "release", "tag", "build", "open", "close", "stop", "start", "do", "go"];
/// An ordinary task, unless the user puts it off.
const TASK_VERBS: &[&str] = &["fix", "debug", "clean", "cleanup", "update", "upgrade", "refactor", "investigate", "look", "check", "test", "review", "verify", "rename", "move", "explain", "tell", "show", "read", "find", "write", "document", "format", "use"];
const THE: &[&str] = &["the", "it", "this", "that", "these", "all", "your", "my", "our", "everything", "again", "tests", "test", "to", "with", "on", "and", "cargo", "npm", "git", "ci", "them", "a", "up", "ahead"];
const ASK_VERBS: &[&str] = &[
    "add", "make", "create", "build", "write", "implement", "change", "remove", "delete", "move", "rename", "replace", "set", "put", "give", "tell", "show", "explain", "find", "figure", "see", "try", "use", "turn", "reduce", "increase", "improve", "speed", "stop", "let", "get", "have", "keep", "fix", "debug", "clean",
    "update", "upgrade", "refactor", "investigate", "look", "check", "test", "review", "verify", "document", "compare", "measure", "send", "draw", "design", "list", "answer", "describe", "open", "close", "split", "restore", "bring",
];

const WHO: &[&str] = &["you", "claude", "codex", "chatgpt", "gpt", "gemini", "copilot", "coordinator", "reviewer", "worker", "assistant", "council", "bot", "ai", "model", "he", "she", "they", "someone", "somebody", "it", "doc", "docs", "document", "plan", "report", "readme", "article", "friend", "message", "reply", "answer", "summary"];
const SAID: &[&str] = &[
    "said", "say", "says", "saying", "suggest", "suggested", "suggests", "suggesting", "propose", "proposed", "proposes", "proposing", "mention", "mentioned", "mentions", "wrote", "write", "writes", "written", "recommend", "recommended", "recommends", "told", "listed", "lists", "offered", "offers", "claimed", "claims", "called", "asked", "thinks", "thought", "wants", "wanted", "planned", "came",
];
const TOLD: &[&str] = &[
    " your suggestion ", " your suggestions ", " your idea ", " your ideas ", " your proposal ", " your plan ", " your list ", " your message ", " your reply ", " your answer ", " your recommendation ", " your comment ", " your todo ", " according to ", " suggested by ", " proposed by ", " recommended by ",
    " suggestion from ", " suggestion of ", " suggestion to ", " idea from ", " the suggestion ", " the suggested ", " the proposed ", " the proposal ", " the recommendation ", " as suggested ", " as proposed ", " quote ", " quoting ",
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
    let mut s = format!(" {} ", s.split_whitespace().collect::<Vec<_>>().join(" "));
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

/// What the clause says by itself.
fn sense(words: &str) -> Sense {
    let start = words.trim_start_matches(" and").trim_start_matches(" but").trim_start_matches(" so");
    let unwanted = has(words, UNWANTED) || UNWANTED_START.iter().any(|w| start.starts_with(w) && start.len() > w.len());
    if unwanted {
        let soon = has(words, NOW) || words.contains(" yet ");
        return if soon && !has(words, &[" anymore ", " any more ", " never "]) { Sense::Defer } else { Sense::Unwanted };
    }
    if has(words, DEFER) {
        Sense::Defer
    } else if has(words, WISH) {
        Sense::Wish
    } else {
        Sense::Nothing
    }
}

/// Repeats what somebody else said.
fn told(words: &str) -> bool {
    let v: Vec<&str> = words.split_whitespace().collect();
    let theirs = v.windows(2).any(|p| p[0].strip_suffix('s').is_some_and(|w| WHO.contains(&w)) && ["idea", "ideas", "suggestion", "suggestions", "proposal", "plan", "list", "words", "recommendation"].contains(&p[1]));
    theirs || has(words, TOLD) || v.iter().enumerate().any(|(i, w)| WHO.contains(w) && v[i + 1..].iter().take(3).any(|w| SAID.contains(w)))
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
        s.starts_with(['-', '*', '•', '+']) || before.strip_suffix(['.', ')']).is_some_and(|b| b.ends_with(|c: char| c.is_ascii_digit()))
    }

    /// The sentence before the list this one is an item of.
    fn heading(&self, n: usize) -> Option<usize> {
        let mut k = n;
        while self.is_item(k) {
            k = k.checked_sub(1)?;
        }
        (k != n && self.said(k).ends_with(':')).then_some(k)
    }

    /// The clauses a quote lies in, only those the title is about when it names any.
    fn about(&self, r: &Range<usize>, title: &str) -> Vec<usize> {
        let all: Vec<usize> = (0..self.pieces.len()).filter(|&i| self.pieces[i].at.start < r.end && r.start < self.pieces[i].at.end).collect();
        let t = terms(title);
        let named: Vec<usize> = all.iter().copied().filter(|&i| shared(&t, &terms(&self.own.s[self.pieces[i].at.clone()])) > 0).collect();
        if named.is_empty() { all } else { named }
    }

    /// What the writer says about the thing in clause `i`: there, before it in the sentence or over its
    /// list, or in words after it that point back.
    fn stance(&self, i: usize, title: &str) -> Sense {
        let n = self.pieces[i].sentence;
        // The last word counts: "a map editor would be nice. No, I don't want that."
        let t = terms(title);
        for (j, p) in self.pieces.iter().enumerate().skip(i + 1) {
            if sense(&p.words) == Sense::Unwanted && ((p.sentence <= n + 1 && points_back(&p.words)) || shared(&t, &terms(&self.own.s[self.pieces[j].at.clone()])) >= t.len().clamp(1, 2)) {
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
        let close = |n: usize, most: usize, back: bool| {
            let all = words(self.said(n));
            let v = all.split_whitespace().count();
            has(&all, DEFER) && (v <= 5 || (back && v <= most && points_back(&all)))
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
        !open && (matches!(first, "what" | "why" | "how" | "who" | "when" | "where" | "which") && (self.said(n).ends_with('?') || !has(&w, WISH))
            || (self.said(n).ends_with('?') && matches!(first, "did" | "does" | "do" | "is" | "are" | "was" | "were" | "has" | "have")))
    }
}

/// A step of the work at hand. `deferred`: the user puts it off.
fn routine(words: &str, deferred: bool) -> bool {
    if words.contains(" park ") || words.contains(" parking lot ") {
        return false;
    }
    let b = body(words);
    let mut v = b.split(' ');
    let (verb, next) = (v.next().unwrap_or(""), v.next().unwrap_or(""));
    let run = (RUN_VERBS.contains(&verb) || CHECK_VERBS.contains(&verb)) && (next.is_empty() || THE.contains(&next));
    // "Build a castle some day" is an idea, "build the app" isn't.
    let run = run && !(matches!(verb, "build" | "open" | "start" | "do") && next == "a");
    run || matches!(verb, "explain" | "tell" | "answer" | "clarify" | "summarize" | "summarise") || has(words, CHORES) || (!deferred && (TASK_VERBS.contains(&verb) || has(words, NOW) || has(words, ORDER))) || has(words, ASKS_TO_KNOW)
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
        let asks = t.said(n).ends_with('?') || has(&all, ORDER) || has(&all, WISH) || has(&all, &[" need ", " needs "]) || ASK_VERBS.contains(&verb);
        let after = (n + 1 < t.sentences.len()).then(|| words(t.said(n + 1))).filter(|w| points_back(w));
        asks
            && !matches!(t.stance(i, title), Sense::Unwanted | Sense::Defer)
            && !has(&all, HELD) && !has(&all, DEFER)
            && !after.is_some_and(|w| has(&w, HELD) || has(&w, DEFER))
            && !t.repeated(n)
            && !(RUN_VERBS.contains(&verb) && (next.is_empty() || THE.contains(&next)))
    })
}

/// Words too general to tell two subjects apart, cut as in [terms].
const GENERAL: &[&str] = &["check", "look", "fix", "fixed", "still", "again", "work", "works", "worki", "thing", "stuff", "probl", "issue", "bug", "bugs", "pleas", "gets", "does", "done", "game", "you", "user", "see", "find", "chang", "impro", "reque", "asked", "nobod", "after", "befor", "first", "just", "now", "will", "they", "them", "then"];

fn subject(s: &str) -> Vec<String> {
    let all = terms(s);
    let v: Vec<String> = all.iter().filter(|w| !GENERAL.contains(&w.as_str())).cloned().collect();
    if v.is_empty() { all } else { v }
}

/// `text` is about the very thing the title and quote name, not merely the same corner of the game.
pub fn mentions(text: &str, title: &str, quote: &str) -> bool {
    let want = subject(&format!("{title}\n{quote}"));
    let have = terms(text);
    !want.is_empty() && shared(&want, &have) >= want.len().min(2)
}

/// A later message of the user's takes the thing back or puts it on hold. `next`: it is their first
/// message after it, so that "never mind" alone is about it.
pub fn takes_back(text: &str, title: &str, quote: &str, next: bool, held: bool) -> bool {
    let t = Text::new(text);
    let want = subject(title);
    t.pieces.iter().enumerate().any(|(i, p)| {
        let off = sense(&p.words) == Sense::Unwanted || (held && (sense(&p.words) == Sense::Defer || has(&p.words, HELD)));
        let here = terms(&t.own.s[p.at.clone()]);
        off && (want.iter().any(|w| here.iter().any(|h| alike(w, h))) || mentions(t.said(p.sentence), title, quote) || (next && i < 2 && (points_back(&p.words) || here.is_empty())))
    })
}

/// The quoted words settle this very card: their sentence names what the card is about and says that it
/// is done, answered or no longer wanted. A plan, a doubt or a question settles nothing.
pub fn settles(text: &str, quote: &str, card: &str, evidence: &str, by_user: bool) -> bool {
    let t = Text::new(text);
    t.own.find(quote).iter().any(|r| {
        let v: Vec<usize> = (0..t.sentences.len()).filter(|&n| t.sentences[n].start < r.end && r.start < t.sentences[n].end).collect();
        v.iter().any(|&n| {
            let said = t.said(n);
            let w = words(said);
            if !mentions(said, card, evidence) || said.ends_with('?') || t.asks(n) || told(&w) {
                return false;
            }
            let raw = format!(" {} ", said.replace(',', " , "));
            let open = has(&raw, &[" i'll ", " we'll ", " i will ", " we will ", " it'll ", " will be ", " going to ", " not yet ", " yet "])
                || has(&w, &[
                    " still ", " later ", " pending ", " todo ", " to do ", " working on ", " looking into ", " look into ", " cant ", " couldnt ", " havent ", " hasnt ", " have not ", " has not ", " not fixed ", " isnt fixed ", " not done ", " isnt done ", " not solved ", " unresolved ", " unsolved ", " on hold ",
                    " waiting ", " blocked ", " need to ", " needs to ", " next ", " might ", " probably ", " perhaps ", " maybe ", " dont know ", " not sure ", " unclear ", " doesnt ", " didnt ", " wasnt ", " started ", " nobody ", " no one ", " should ", " could ", " keeps losing ", " again ", " please ", " tomorrow ",
                ]);
            let withdrawn = t.sentence(n).any(|i| sense(&t.pieces[i].words) == Sense::Unwanted);
            if by_user {
                let done = has(&w, &[" fixed ", " solved ", " works ", " working now ", " resolved ", " done ", " sorted ", " answered ", " got it ", " thanks ", " thank you ", " found it ", " figured ", " i did ", " no problem "]);
                (withdrawn && !has(&w, DEFER)) || (done && !open)
            } else {
                !open && !withdrawn
            }
        })
    })
}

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
            "You suggested: later we could add a fishing minigame, I like it?",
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
            ("I want a map editor but no photo mode", "I want a map editor but no photo mode"), ("Not wanted:\n- photo mode for players\n- maps", "photo mode for players"), ("A photo mode is a bad idea", "A photo mode is a bad idea"),
        ] {
            assert!(!proposes(t, "Photo mode", q), "{t}");
        }
        assert!(proposes("I want a map editor but no photo mode", "Map editor", "I want a map editor but no photo mode"));
        assert!(takes_back("Forget the photo mode after all", "Photo mode", "maybe a photo mode", false, false) && takes_back("Never mind.", "Photo mode", "maybe a photo mode", true, false));
        assert!(!takes_back("I don't want the lamps to flicker", "Photo mode", "maybe a photo mode", true, false));
    }

    #[test]
    fn a_request_that_is_put_off_or_held_is_not_open() {
        const Q: &str = "check why the savegame loses the quest log";
        let r = |t: &str| requests(t, "Quest log lost in savegame", Q);
        assert!(r("Please check why the savegame loses the quest log.") && r("Hi. Can you check why the savegame loses the quest log? The lamps are fine."));
        for t in ["Please check why the savegame loses the quest log later.", "Hold off for now, then check why the savegame loses the quest log.", "Once the lamps are done, check why the savegame loses the quest log.",
            "Please check why the savegame loses the quest log. No rush, do it later.", "Please check why the savegame loses the quest log. Wait with that until Friday.", "You said to check why the savegame loses the quest log.",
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
        assert!(s("Never mind the quest log, that was my mistake.", "Never mind the quest log", true) && s("Thanks, the quest log works.", "the quest log works", true));
        for t in ["The lamps are fixed now.", "The savegame loads faster now.", "I'll look at the quest log in the savegame.", "The quest log in the savegame isn't fixed yet.", "Is the quest log in the savegame fixed?", "Still working on the quest log in the savegame.",
            "The lamps are fixed. I haven't looked at the quest log."] {
            assert!(!s(t, t, false), "{t}");
        }
        for t in ["What about the quest log in the savegame?", "The savegame still loses the quest log.", "Never mind the lamps.", "Please fix the quest log in the savegame."] {
            assert!(!s(t, t, true), "{t}");
        }
        assert!(!s("The lamps are fixed. The savegame keeps the quest log now.", "The lamps are fixed", false), "the quoted part itself");
    }
}
