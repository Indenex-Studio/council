// Search over everything in one snapshot. The index is built once per snapshot; what people write is indexed
// apart from it, because it changes while the files don't. Matching is a plain scan over folded text, which
// stays well under a frame for a few thousand records and a few hundred kilobytes of pages.
import type { Entry, Snapshot } from "./types";

export type HitGroup = "record" | "page" | "media" | "quest" | "decision" | "note";
export const GROUPS: readonly (readonly [HitGroup, string])[] = [
  ["record", "Items, recipes and creatures"], ["page", "Pages"], ["media", "Pictures and videos"], ["quest", "Quests"], ["decision", "Decisions"], ["note", "Notes"],
];
/** One searchable thing. A page is one of these per heading, so that a hit can open the exact place. */
interface Doc {
  key: string; group: HitGroup;
  /** The record, page, media or quest to open. Null for a decision or note about nothing in this snapshot. */
  open: string | null; anchor?: string;
  id: string; title: string; detail: string; text: string;
  fId: string; fTitle: string; fDetail: string; fText: string;
}
export interface SearchIndex { docs: Doc[] }
export interface Hit { key: string; group: HitGroup; open: string | null; anchor?: string; title: string; detail: string; /** Text around the match, with the matches marked. */ snippet?: Part[] }
export interface Part { text: string; match: boolean }
export interface HitList { group: HitGroup; name: string; hits: Hit[]; total: number }

/** Lower case without accents. Every character stays one character, so positions fit the original. */
export const fold = (s: string) => s.replace(/[\u00c0-\u024f]/g, c => c.normalize("NFD")[0]).toLowerCase();
const words = (q: string) => [...new Set(fold(q).split(/\s+/).filter(Boolean))];
const join = (...parts: (string | undefined | null | false)[]) => parts.filter(Boolean).join(" · ");

function doc(group: HitGroup, key: string, open: string | null, id: string, title: string, detail: string, text: string, anchor?: string): Doc {
  return { key, group, open, anchor, id, title, detail, text, fId: fold(id), fTitle: fold(title), fDetail: fold(detail), fText: fold(text) };
}

/** Markdown without its marks, on one line. */
export function plain(markdown: string): string {
  return markdown
    .replace(/<!--[\s\S]*?-->/g, " ")
    .replace(/^\s*(```|~~~).*$/gm, " ")
    .replace(/^\s*\|?[\s:|-]*-{2,}[\s:|-]*$/gm, " ")
    .replace(/!?\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/^\s*(?:#{1,6}|>|[-*+]|\d+\.)\s+/gm, "")
    .replace(/[*`]+/g, "")
    .replace(/\|+/g, " ")
    .replace(/\s+/g, " ").trim();
}

/** The parts of a page between its headings, in order. The first has no heading when text comes before one. */
export function sections(markdown: string, headings: Snapshot["pages"][number]["headings"]): { id?: string; title?: string; text: string }[] {
  const out: { id?: string; title?: string; lines: string[] }[] = [{ lines: [] }];
  let next = 0, fence = "";
  for (const line of markdown.split("\n")) {
    const mark = /^\s*(```|~~~)/.exec(line)?.[1];
    if (mark) fence = fence ? (fence === mark ? "" : fence) : mark;
    const title = fence ? undefined : /^\s{0,3}#{1,6}\s+(.+?)\s*#*\s*$/.exec(line)?.[1];
    if (title !== undefined) {
      // The importer may list fewer headings than the page has. Those keep belonging to the one above.
      const at = headings.findIndex((h, i) => i >= next && plain(h.title) === plain(title));
      if (at >= 0) {
        next = at + 1;
        out.push({ id: headings[at].id, title: headings[at].title, lines: [] });
        continue;
      }
    }
    out.at(-1)!.lines.push(line);
  }
  return out.map(({ lines, ...s }) => ({ ...s, text: plain(lines.join("\n")) })).filter(s => s.id || s.text);
}

export function buildIndex(s: Snapshot): SearchIndex {
  const docs: Doc[] = [];
  for (const r of s.records) docs.push(doc("record", "r:" + r.id, r.id, r.id, r.title, join(r.kind[0]?.toUpperCase() + r.kind.slice(1), r.profession, r.location, r.rarity), [
    r.summary, r.station, r.tool, r.minigame, r.owner, ...(r.tags ?? []), ...(r.needs ?? []).map(n => n.name), ...(r.facts ?? []).map(f => `${f.label} ${f.value}`),
    ...(r.missing?.length ? ["Missing: " + r.missing.join(", ")] : []), r.source.path,
  ].filter(Boolean).join(" · ")));
  for (const p of s.pages) {
    docs.push(doc("page", "p:" + p.id, p.id, p.id, p.title, join(p.system, p.owner), p.path));
    sections(p.markdown, p.headings).forEach((x, i) => {
      // A first heading that repeats the page's title opens the page itself.
      const top = !x.title || fold(x.title) === fold(p.title);
      docs.push(doc("page", `p:${p.id}:${i}`, p.id, "", top ? p.title : x.title!, top ? join(p.system, p.owner) : p.title, x.text, top ? undefined : x.id));
    });
  }
  for (const m of s.media) docs.push(doc("media", "m:" + m.id, m.id, m.id, m.title, m.kind === "video" ? "Video" : m.role === "concept" ? "Concept art" : m.role[0].toUpperCase() + m.role.slice(1), join(m.origin, m.path)));
  for (const q of s.quests) docs.push(doc("quest", "q:" + q.id, q.id, q.id, q.title, "Quest", join(q.summary, ...q.nodes.map(n => join(n.title, n.text)))));
  s.decisions.forEach((d, i) => docs.push(doc("decision", "s:" + (d.id ?? i), d.record ?? d.media?.id ?? null, d.id ?? "", titleIn(s, d.record ?? d.media?.id), "Decision from the files", join(d.reason, d.alternatives, d.tradeoffs, d.by))));
  return { docs };
}
function titleIn(s: Snapshot, id: string | null | undefined): string {
  if (!id) return "General";
  return (s.records.find(r => r.id === id) ?? s.pages.find(p => p.id === id) ?? s.media.find(m => m.id === id) ?? s.quests.find(q => q.id === id))?.title ?? id;
}
/** Notes and decisions written in Council. `title` gives the name of what they are about. */
export function indexEntries(entries: Entry[], title: (id: string) => string): SearchIndex {
  const docs: Doc[] = [];
  for (const e of entries) {
    const about = e.subject ? title(e.subject) : "General";
    if (e.kind === "note") docs.push(doc("note", "n:" + e.id, e.subject, "", about, "Note by " + e.by, (e as Entry<"note">).data.text));
    if (e.kind === "decision") {
      const d = (e as Entry<"decision">).data;
      docs.push(doc("decision", "d:" + e.id, e.subject, "", about, "Decision by " + e.by, join(d.reason, d.alternatives, d.tradeoffs, d.thread)));
    }
  }
  return { docs };
}

const startsWord = (text: string, w: string) => {
  for (let i = text.indexOf(w); i >= 0; i = text.indexOf(w, i + 1)) if (i === 0 || !/[\p{L}\p{N}]/u.test(text[i - 1])) return true;
  return false;
};
/** 0: no match. */
function score(d: Doc, q: string, ws: string[]): number {
  if (d.fTitle === q || d.fId === q) return 1000;
  if (d.fTitle.startsWith(q)) return 800;
  if (d.fId.startsWith(q)) return 700;
  let inTitle = true, starts = true, inDetail = true;
  for (const w of ws) {
    const title = d.fTitle.includes(w) || d.fId.includes(w);
    inTitle &&= title;
    starts &&= title && startsWord(d.fTitle, w);
    if (title) continue;
    const detail = d.fDetail.includes(w);
    inDetail &&= detail;
    if (!detail && !d.fText.includes(w)) return 0;
  }
  if (starts) return 600;
  if (inTitle) return 400;
  if (inDetail) return 250;
  return ws.length > 1 && d.fText.includes(q) ? 150 : 100;
}

/** Splits text at the words that match. */
export function mark(text: string, ws: string[]): Part[] {
  const f = fold(text), parts: Part[] = [];
  let at = 0;
  while (at < text.length) {
    let from = -1, len = 0;
    for (const w of ws) {
      const i = f.indexOf(w, at);
      if (i >= 0 && (from < 0 || i < from || (i === from && w.length > len))) { from = i; len = w.length; }
    }
    if (from < 0) break;
    if (from > at) parts.push({ text: text.slice(at, from), match: false });
    parts.push({ text: text.slice(from, from + len), match: true });
    at = from + len;
  }
  if (at < text.length) parts.push({ text: text.slice(at), match: false });
  return parts;
}
function snippet(d: Doc, q: string, ws: string[]): Part[] | undefined {
  const phrase = d.fText.indexOf(q);
  const first = phrase >= 0 ? phrase : Math.min(...ws.map(w => d.fText.indexOf(w)).filter(i => i >= 0));
  if (!Number.isFinite(first)) return undefined;
  let from = Math.max(0, first - 40);
  if (from) from = Math.min(first, d.text.indexOf(" ", from) + 1 || from);
  const to = Math.min(d.text.length, first + 110);
  return mark((from ? "…" : "") + d.text.slice(from, to).trim() + (to < d.text.length ? "…" : ""), ws);
}

/** The best matches, grouped. The group with the best match comes first. */
export function search(indexes: SearchIndex[], query: string, limit = 6): HitList[] {
  const ws = words(query), q = fold(query).trim().replace(/\s+/g, " ");
  if (!ws.length) return [];
  const found = new Map<HitGroup, { d: Doc; s: number }[]>();
  for (const { docs } of indexes) for (const d of docs) {
    const s = score(d, q, ws);
    if (!s) continue;
    const list = found.get(d.group);
    if (list) list.push({ d, s }); else found.set(d.group, [{ d, s }]);
  }
  const order = GROUPS.map(([g]) => g);
  return [...found].map(([group, all]) => {
    all.sort((a, b) => b.s - a.s || a.d.title.length - b.d.title.length || (a.d.title < b.d.title ? -1 : a.d.title > b.d.title ? 1 : 0));
    // The page itself and its first part open the same place. Keep the better one.
    const seen = new Set<string>();
    const unique = group === "page" ? all.filter(({ d }) => { const k = d.open + "#" + (d.anchor ?? ""); return !seen.has(k) && seen.add(k); }) : all;
    return { group, name: GROUPS.find(([g]) => g === group)![1], total: unique.length, best: unique[0].s,
      hits: unique.slice(0, limit).map(({ d, s }) => ({ key: d.key, group, open: d.open, anchor: d.anchor, title: d.title, detail: d.detail, snippet: s <= 150 || group === "note" || group === "decision" ? snippet(d, q, ws) : undefined })) };
  }).sort((a, b) => b.best - a.best || order.indexOf(a.group) - order.indexOf(b.group)).map(({ best: _, ...list }) => list);
}
