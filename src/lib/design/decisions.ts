// Rules for design decisions. A decision is only ever added, belongs to one exact picture (or to a design),
// and is replaced by naming it in a later one. Nothing here decides anything for a person.
import type { DecisionData, Entry, Media, Snapshot, Verdict } from "./types";

export type Scope = DecisionData["scope"];
export interface Decision extends DecisionData {
  id: string;
  /** What it is about: a picture, record, page or quest ID. */
  subject: string | null;
  /** Undefined for a decision that came with the files, which carry no date. */
  at?: number;
  origin: "council" | "files";
}

export const VERDICTS: Record<Verdict, string> = { approve: "Approved", revise: "Changes wanted", reject: "Rejected", defer: "Put off" };
export const VERDICT_ACTIONS: Record<Verdict, string> = { approve: "Approve", revise: "Ask for changes", reject: "Reject", defer: "Decide later" };
export const SCOPES: Record<Scope, string> = { concept: "Concept", design: "Design", "in-game": "In the game" };
export const SCOPE_HELP: Record<Scope, string> = {
  concept: "About the idea and the look in this picture. It says nothing about the result in the game.",
  design: "About the rules or the plan. It says nothing about what has been built.",
  "in-game": "About what this shows of the running game. It doesn't release anything.",
};
const isVerdict = (v: unknown): v is Verdict => typeof v === "string" && Object.hasOwn(VERDICTS, v);

/** The same decision keeps this ID wherever it stands in the files and whichever import it came with. */
function contentId(d: DecisionData): string {
  const text = JSON.stringify([d.record, d.media?.id, d.media?.sha256, d.scope, d.verdict, d.reason, d.alternatives, d.tradeoffs, d.thread, d.supersedes, d.by].map(x => x ?? null));
  let a = 0xdeadbeef, b = 0x41c6ce57;
  for (let i = 0; i < text.length; i++) {
    const c = text.charCodeAt(i);
    a = Math.imul(a ^ c, 2654435761);
    b = Math.imul(b ^ c, 1597334677);
  }
  return "file-" + [a, b].map(n => (n >>> 0).toString(36).padStart(7, "0")).join("");
}

/** Everything decided so far, newest first. Decisions from the files have no date and come last. */
export function decisions(snapshot: Snapshot | null, entries: Entry[]): Decision[] {
  const own = (entries.filter(e => e.kind === "decision") as Entry<"decision">[])
    .map((e): Decision => ({ ...e.data, id: e.id, subject: e.subject ?? e.data.media?.id ?? e.data.record ?? null, revision: e.revision, by: e.by, at: e.created_at, origin: "council" }))
    .sort((a, b) => b.at! - a.at!);
  const seen = new Set(own.map(d => d.id));
  const filed = (snapshot?.decisions ?? []).flatMap((d): Decision[] => {
    const id = d.id || contentId(d);
    if (seen.has(id) || !isVerdict(d.verdict)) return [];
    seen.add(id);
    return [{ ...d, id, subject: d.media?.id ?? d.record ?? null, origin: "files" }];
  });
  return [...own, ...filed];
}

export interface History {
  list: Decision[];
  byId: Map<string, Decision>;
  /** Which decisions replaced this one. More than one is a contradiction the page shows. */
  replacedBy: Map<string, Decision[]>;
  /** Decisions that replace each other in a circle. None of them counts as replaced. */
  circular: Set<string>;
}
export function history(list: Decision[]): History {
  const byId = new Map(list.map(d => [d.id, d]));
  const circular = new Set<string>(), done = new Set<string>();
  for (const d of list) {
    const path: string[] = [];
    let at: string | undefined = d.id;
    while (at && byId.has(at) && !done.has(at)) {
      const seen = path.indexOf(at);
      if (seen >= 0) { path.slice(seen).forEach(id => circular.add(id)); break; }
      path.push(at);
      at = byId.get(at)!.supersedes;
    }
    path.forEach(id => done.add(id));
  }
  const replacedBy = new Map<string, Decision[]>();
  for (const d of list) if (d.supersedes && byId.has(d.supersedes) && !(circular.has(d.id) && circular.has(d.supersedes)))
    replacedBy.set(d.supersedes, [...replacedBy.get(d.supersedes) ?? [], d]);
  return { list, byId, replacedBy, circular };
}
export const stands = (h: History, d: Decision) => !h.replacedBy.has(d.id);
/** The decisions this one replaced, latest first. Stops at a gap or a circle. */
export function earlier(h: History, d: Decision): Decision[] {
  const chain: Decision[] = [], seen = new Set([d.id]);
  for (let next = d.supersedes; next && !seen.has(next); ) {
    seen.add(next);
    const found = h.byId.get(next);
    if (!found) break;
    chain.push(found);
    next = found.supersedes;
  }
  return chain;
}

/** What a picture can be approved as. Art can never stand in for the game. */
export const scopesFor = (media: Pick<Media, "role"> | undefined): Scope[] =>
  !media ? ["design", "concept"] : media.role === "concept" ? ["concept", "design"] : ["in-game", "design"];

export interface PictureState {
  /** Decisions about exactly these bytes, one per scope. */
  current: Partial<Record<Scope, Decision>>;
  /** Decisions about an earlier version, for scopes that this version has no decision for yet. */
  outdated: Partial<Record<Scope, Decision>>;
  /** The newest decision about exactly these bytes. */
  latest?: Decision;
}
/** The hash alone says what was seen: a renamed file keeps its decision, a changed one doesn't. */
export function pictureState(h: History, media: Media): PictureState {
  const state: PictureState = { current: {}, outdated: {} };
  const standing = h.list.filter(d => d.media && stands(h, d));
  for (const d of standing) if (media.sha256 && d.media!.sha256 === media.sha256) {
    state.current[d.scope] ??= d;
    state.latest ??= d;
  }
  for (const d of standing) if (d.media!.id === media.id && d.media!.sha256 !== media.sha256 && !state.current[d.scope]) state.outdated[d.scope] ??= d;
  return state;
}
export const isOutdated = (s: PictureState) => Object.keys(s.outdated).length > 0;

/** The decisions that count for something that isn't a picture. A verdict on its art isn't one on the design. */
export const about = (h: History, id: string) => h.list.filter(d => stands(h, d) && (d.subject === id || d.record === id) && (!d.media || d.scope === "design"));

/** Why this decision can't be saved, in plain words, or null. */
export function problemWith(d: DecisionData, subject: string | null, h: History, media?: Media): string | null {
  if (!d.reason.trim()) return "Write a short reason first.";
  if (media && !scopesFor(media).includes(d.scope)) return d.scope === "in-game" ? "This is a concept picture. Judge the game from a picture of the game." : "This is a picture from the game, not a concept.";
  if (!media && d.scope === "in-game") return "Open a picture or video from the game to judge the result in the game.";
  if (media && (d.media?.id !== media.id || d.media.sha256 !== media.sha256)) return "The picture has changed. Look at the new version first.";
  if (!d.supersedes) return null;
  const old = h.byId.get(d.supersedes);
  if (!old) return "The decision you want to replace isn't here any more.";
  if (!stands(h, old)) return "That decision has already been replaced. Replace the newer one.";
  if (old.subject !== subject) return "A decision can only replace one about the same thing.";
  if (old.scope !== d.scope) return `That decision is about the ${SCOPES[old.scope].toLowerCase()}. It can't be replaced by one about the ${SCOPES[d.scope].toLowerCase()}.`;
  return null;
}
/** The standing decisions a new one may replace. */
export const replaceable = (h: History, subject: string | null, scope: Scope, media?: Media) =>
  h.list.filter(d => subject !== null && d.subject === subject && d.scope === scope && stands(h, d) && (!media || d.media?.sha256 === media.sha256));

export interface Filter { verdict?: Verdict | ""; scope?: Scope | ""; item?: string; /** Pictures of that item. */ pictures?: Set<string>; text?: string; standing?: boolean }
export function filter(h: History, f: Filter, title: (id: string) => string): Decision[] {
  const words = (f.text ?? "").toLocaleLowerCase().split(/\s+/).filter(Boolean);
  return h.list.filter(d => {
    if (f.verdict && d.verdict !== f.verdict || f.scope && d.scope !== f.scope || f.standing && !stands(h, d)) return false;
    if (f.item && d.subject !== f.item && d.record !== f.item && d.media?.id !== f.item && !f.pictures?.has(d.media?.id ?? "")) return false;
    if (!words.length) return true;
    const text = [d.id, d.reason, d.alternatives, d.tradeoffs, d.thread, d.by, d.subject && title(d.subject), d.record && title(d.record)].filter(Boolean).join(" ").toLocaleLowerCase();
    return words.every(w => text.includes(w));
  });
}

export interface Awaiting {
  id: string; title: string; type: "media" | "record" | "page" | "quest";
  why: "changed" | "review" | "deferred" | "undecided";
  /** One sentence for people. */
  text: string;
  /** The earlier decision, when there is one. */
  decision?: Decision;
}
/** What waits for a person, most pressing first: changed pictures, things marked for review, decisions put off,
 *  then pictures and proposals that nobody has judged. */
export function awaiting(snapshot: Snapshot | null, entries: Entry[]): Awaiting[] {
  if (!snapshot) return [];
  const h = history(decisions(snapshot, entries));
  const found: Awaiting[] = [];
  const replaced = new Set(snapshot.media.flatMap(m => m.compareWith && m.compareWith !== m.id ? [m.compareWith] : []));
  for (const m of snapshot.media) {
    const s = pictureState(h, m), old = Object.values(s.outdated)[0];
    const add = (why: Awaiting["why"], text: string, decision?: Decision) => found.push({ id: m.id, title: m.title, type: "media", why, text, decision });
    if (old) add("changed", `The file has changed since it was marked “${VERDICTS[old.verdict]}”.`, old);
    else if (s.latest?.verdict === "defer") add("deferred", "This decision was put off.", s.latest);
    else if (!s.latest && !replaced.has(m.id)) add("undecided", m.role === "concept" ? "Nobody has judged this picture yet." : "Nobody has judged this result yet.");
  }
  // One pass over the decisions, so that thousands of records stay quick.
  const judged = new Map<string, Decision>();
  for (const d of h.list) if (stands(h, d) && (!d.media || d.scope === "design")) for (const id of [d.subject, d.record]) if (id && !judged.has(id)) judged.set(id, d);
  const review = new Map((entries.filter(e => e.kind === "stage") as Entry<"stage">[]).flatMap(e => e.data.review && e.subject ? [[e.subject, e]] : []));
  const media = new Set(snapshot.media.map(m => m.id));
  const things = [
    ...snapshot.records.map(r => ({ ...r, type: "record" as const })), ...snapshot.pages.map(p => ({ ...p, type: "page" as const })), ...snapshot.quests.map(q => ({ ...q, type: "quest" as const })),
  ];
  for (const { id, title, state, type } of things) {
    if (media.has(id)) continue;
    const d = judged.get(id), asked = review.get(id);
    if (asked && !(d?.at && d.at >= asked.updated_at)) found.push({ id, title, type, why: "review", text: "Marked for your review.", decision: d });
    else if (d?.verdict === "defer") found.push({ id, title, type, why: "deferred", text: "This decision was put off.", decision: d });
    else if (!d && (state === "proposal" || state === "playtest")) found.push({ id, title, type, why: "undecided", text: state === "proposal" ? "A proposal without a decision." : "In playtest, without a decision." });
  }
  const order = { changed: 0, review: 1, deferred: 2, undecided: 3 };
  return found.sort((a, b) => order[a.why] - order[b.why]);
}
