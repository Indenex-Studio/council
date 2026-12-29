// Markdown files as pages. The text stays as it is and untrusted; only front matter is taken off.
import type { Page } from "../types";
import { compact, date, evidenceState, own, resolvePath, safeKey, slugger, text, words, type Json } from "./check";

const stem = (path: string) => path.replace(/^.*\//, "").replace(/\.[^.]+$/, "");
const isReadme = (path: string) => /(^|\/)(readme|index)\.(md|markdown)$/i.test(path);

/** `key: value` lines between two `---` lines at the very start. */
function frontMatter(source: string): { meta: Json; body: string } {
  const m = /^---[ \t]*\r?\n([\s\S]{0,8000}?)\r?\n---[ \t]*(?:\r?\n|$)/.exec(source);
  const meta: Json = {};
  if (!m) return { meta, body: source };
  let any = false;
  for (const line of m[1].split(/\r?\n/)) {
    const kv = /^([A-Za-z][\w -]*):\s*(.*)$/.exec(line);
    if (!kv) continue;
    any = true;
    const key = kv[1].trim().toLowerCase();
    if (safeKey(key)) meta[key] = kv[2].trim().replace(/^(["'])(.*)\1$/, "$2");
  }
  // Two rules with prose between them aren't front matter.
  return any ? { meta, body: source.slice(m[0].length) } : { meta, body: source };
}

/** A heading as it is read, without the marks for bold, code and links. */
export const plain = (s: string) => s.replace(/\s+#+\s*$/, "").replace(/!?\[([^\]]*)\]\([^)]*\)/g, "$1").replace(/`([^`]*)`/g, "$1")
  .replace(/(\*\*|__)(?=\S)(.+?)\1/g, "$2").replace(/(^|[^\p{L}\p{N}*])([*_])(?=\S)(.+?)\2(?![\p{L}\p{N}])/gu, "$1$3").replace(/\\([\\`*_{}[\]()#+\-.!])/g, "$1").trim();

export function headings(markdown: string): Page["headings"] {
  const out: Page["headings"] = [];
  const id = slugger();
  let fence: string | null = null, before = "";
  for (const line of markdown.split(/\r?\n/)) {
    const mark = /^ {0,3}(`{3,}|~{3,})(.*)$/.exec(line);
    if (fence) {
      if (mark && mark[1][0] === fence[0] && mark[1].length >= fence.length && !mark[2].trim()) fence = null;
      before = "";
      continue;
    }
    if (mark && !(mark[1][0] === "`" && mark[2].includes("`"))) { fence = mark[1]; before = ""; continue; }
    const atx = /^ {0,3}(#{1,6})(?:[ \t]+(.*))?$/.exec(line);
    const under = !atx && before && /^ {0,3}(=+|-+)[ \t]*$/.exec(line);
    const title = plain(atx ? atx[2] ?? "" : under ? before : "");
    if (title && out.length < 2000) out.push({ level: atx ? atx[1].length : (under as RegExpExecArray)[1][0] === "=" ? 1 : 2, title: title.slice(0, 300), id: id(title) });
    // Only an ordinary paragraph line can turn into an underlined heading.
    before = atx || under || /^(\s*$| {4}|\t|\s*([>|]|[-+*] |\d+[.)] ))/.test(line) ? "" : line;
  }
  return out;
}

/** A date in the first lines, when it stands alone or as one part of a line such as "28 December 2026 · Draft". */
function statedDate(body: string): string | undefined {
  for (const line of body.slice(0, 3000).split(/\r?\n/).filter(l => l.trim()).slice(0, 6))
    for (const part of line.replace(/\*\*|__/g, "").split(/[·•|]/)) {
      const d = date(part.replace(/^\s*(last\s+)?(date|updated|written)\s*[:·]?\s+/i, ""));
      if (d) return d;
    }
}

const GENERAL = new Set(["doc", "docs", "documentation", "design", "designs", "reference", "wiki", "pages", "content", "data", "src", "tools", "notes"]);
/** The first folder that says more than "docs", or else the last general one. */
function systemOf(path: string): string | undefined {
  const folders = path.split("/").slice(0, -1);
  const name = folders.find(f => !GENERAL.has(f.toLowerCase())) ?? folders.at(-1);
  return name && words(name).slice(0, 80);
}

export function toPage(path: string, source: string): Page {
  const { meta, body } = frontMatter(source.replace(/^\uFEFF/, ""));
  const heads = headings(body);
  return { headings: heads, ...compact<Omit<Page, "headings">>({
    id: path, path, markdown: body,
    title: text(own(meta, "title")) ?? heads[0]?.title ?? words(stem(path)),
    system: text(own(meta, "system"), 80) ?? systemOf(path),
    state: evidenceState(own(meta, "state") ?? own(meta, "status")),
    owner: text(own(meta, "owner") ?? own(meta, "author"), 120),
    date: date(own(meta, "date") ?? own(meta, "updated")) ?? statedDate(body),
    pinned: isReadme(path) || undefined,
  }) };
}

/** Paths that a page links to, each once, within the import. A folder stands for its README. */
export function linksOf(page: Page, known: ReadonlySet<string>, guides: ReadonlyMap<string, string>): string[] {
  const out = new Set<string>();
  for (const m of page.markdown.matchAll(/\]\(\s*<?([^()<>\s]{1,500})>?(?:\s+["'][^"'\n]{0,300}["'])?\s*\)/g)) {
    const target = resolvePath(page.path, m[1]);
    if (target === null) continue;
    const hit = known.has(target) ? target : guides.get(target);
    if (hit && hit !== page.path) out.add(hit);
  }
  return [...out];
}
/** Folder → its README. */
export const guidesOf = (pages: Page[]) => new Map(pages.filter(p => isReadme(p.path)).map(p => [p.path.replace(/\/?[^/]*$/, ""), p.id]));

// ---- mentions
const WORD = /[\p{L}\p{M}\p{N}]+/gu;
const MAX_WORDS = 8;
interface Title { ids: string[]; title: string; single: boolean }
/** Finds record titles in long texts with one pass per text, whatever the number of titles. */
export class Mentions {
  private titles = new Map<string, Title>();
  /** First word → how many words the titles that start with it have, most first. */
  private lengths = new Map<string, number[]>();

  constructor(records: Iterable<{ id: string; title: string }>) {
    for (const r of records) {
      const parts = r.title.toLowerCase().match(WORD);
      if (!parts || parts.length > MAX_WORDS || (r.title.match(/\p{L}/gu)?.length ?? 0) < 3) continue;
      const key = parts.join(" "), known = this.titles.get(key);
      if (known) { if (known.ids.length < 4) known.ids.push(r.id); continue; }
      this.titles.set(key, { ids: [r.id], title: r.title.trim().replace(/\s+/g, " "), single: parts.length === 1 });
      const sizes = this.lengths.get(parts[0]) ?? [];
      if (!sizes.includes(parts.length)) this.lengths.set(parts[0], [...sizes, parts.length].sort((a, b) => b - a));
    }
  }
  /** Record IDs with how often the text names them, most first. A longer title wins over a shorter one inside it.
   *  A title of one word only counts with its own capitals, since "stone" is also just a word. */
  in(source: string, max: number): [id: string, count: number][] {
    const at: number[] = [], end: number[] = [], low: string[] = [];
    for (const m of source.matchAll(WORD)) { at.push(m.index); end.push(m.index + m[0].length); low.push(m[0].toLowerCase()); }
    const found = new Map<string, number>();
    for (let i = 0; i < low.length; i++) {
      const sizes = this.lengths.get(low[i]);
      if (!sizes) continue;
      for (const n of sizes) {
        if (i + n > low.length) continue;
        const hit = this.titles.get(n === 1 ? low[i] : low.slice(i, i + n).join(" "));
        if (!hit) continue;
        // The marks between the words have to match too: "tarn, reed" isn't "Tarn reed".
        const raw = source.slice(at[i], end[i + n - 1]).replace(/\s+/g, " ");
        const title = hit.title.replace(/^[^\p{L}\p{M}\p{N}]+|[^\p{L}\p{M}\p{N}]+$/gu, "");
        if (hit.single ? raw !== title : raw.toLowerCase() !== title.toLowerCase()) continue;
        for (const id of hit.ids) found.set(id, (found.get(id) ?? 0) + 1);
        i += n - 1;
        break;
      }
    }
    return [...found].sort((a, b) => b[1] - a[1]).slice(0, max);
  }
}
