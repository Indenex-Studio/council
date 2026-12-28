// Worker threads named in a message ("T323", "thread 323", "threads 323 and 376") become links to
// them. Only numbers of threads that exist in the message's project are linked.
import { projects } from "./projects.svelte";
import { app } from "./state.svelte";

export interface ThreadTarget { id: string; title: string }
export interface Part { text: string; number?: number }

// No lookbehind: an older phone browser would refuse to load the whole script.
const NAMED = /(^|[^\w.#=-])(?:(T(\d{1,7}))(?![\w-]|\.\w)|(threads )(#?\d{1,7}(?:(?:, and |, or |, | and | or | & |\/)#?\d{1,7})*)(?![\w-]|\.\w)|(thread #?(\d{1,7}))(?![\w-]|\.\w))/gi;

/** Split text into plain parts and parts that name a thread. Joined, they give the text back. */
export function threadParts(text: string): Part[] {
  const parts: Part[] = [];
  let at = 0;
  const add = (start: number, label: string, number: string) => {
    if (start > at) parts.push({ text: text.slice(at, start) });
    parts.push({ text: label, number: Number(number) });
    at = start + label.length;
  };
  for (const m of text.matchAll(NAMED)) {
    // After a slash only as in "T1/T2": not in an address or a path.
    if (m[1] === "/" && !(at === m.index && parts.at(-1)?.number !== undefined)) continue;
    const start = m.index + m[1].length;
    if (m[2]) {
      if (m[2][0] === "T") add(start, m[2], m[3]);
    } else if (m[4]) {
      for (const n of m[5].matchAll(/#?(\d+)/g)) add(start + m[4].length + n.index, n[0], n[1]);
    } else add(start, m[6], m[7]);
  }
  if (at < text.length) parts.push({ text: text.slice(at) });
  return parts;
}

/** The threads a text names, as a string that stays equal while they do, so that worker updates
    don't render every message again. Empty when there is nothing to link. */
export function threadsNamed(text: string, projectId: string | null | undefined): string {
  if (!projectId) return "";
  const numbers = new Set<number>();
  for (const p of threadParts(text)) if (p.number !== undefined) numbers.add(p.number);
  if (!numbers.size) return "";
  const found: [number, ThreadTarget][] = [];
  for (const t of projects.threads[projectId] ?? [])
    if (t.kind === "worker" && numbers.has(t.number)) found.push([t.number, { id: t.id, title: t.title }]);
  return found.length ? JSON.stringify(found) : "";
}
export const targets = (named: string) => new Map<number, ThreadTarget>(named ? JSON.parse(named) : []);

export function openWorker(id: string, projectId: string) {
  app.view = { kind: "thread", id, projectId };
}

/** Rendered, already sanitized Markdown with the links added. */
export function linkThreads(html: string, known: ReadonlyMap<number, ThreadTarget>): string {
  if (!known.size) return html;
  const root = document.createElement("template");
  root.innerHTML = html;
  addThreadLinks(root.content, known);
  return root.innerHTML;
}

/** Add the links in place. Other links and code blocks stay as they are; inline code is linked only when
    it is nothing but the thread's name. Returns every thread number in the text, also of threads that
    don't exist yet. */
export function addThreadLinks(root: DocumentFragment, known: ReadonlyMap<number, ThreadTarget>): Set<number> {
  const numbers = new Set<number>();
  const walk = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  const texts: Text[] = [];
  while (walk.nextNode()) texts.push(walk.currentNode as Text);
  for (const node of texts) {
    if (node.parentElement?.closest("a, pre")) continue;
    const parts = threadParts(node.data);
    for (const p of parts) if (p.number !== undefined) numbers.add(p.number);
    if (!parts.some((p) => p.number !== undefined && known.has(p.number))) continue;
    if (parts.length > 1 && node.parentElement?.closest("code")) continue;
    node.replaceWith(...parts.map((p) => {
      const to = p.number === undefined ? undefined : known.get(p.number);
      if (!to) return document.createTextNode(p.text);
      const a = document.createElement("a");
      a.href = "#thread";
      a.className = "thread-link";
      a.title = `Open worker thread: ${to.title}`;
      a.dataset.thread = to.id;
      a.textContent = p.text;
      return a;
    }));
  }
  return numbers;
}
