// What a page's Markdown points to. The app's renderer drops relative addresses and pictures on purpose,
// so this reads them from the source text. Nothing here makes HTML.
import MarkdownIt from "markdown-it";
import type { Media, Page, Snapshot } from "./types";

// The same settings as lib/markdown.ts, so that links come in the same order as in the rendered page.
const md = new MarkdownIt({ html: false, linkify: true, breaks: false, typographer: false });

export type PagePart = { text: string } | { image: string; alt: string };
/** The text between pictures that stand on their own, the pictures, and every link's target in reading order. */
export function readPage(markdown: string): { parts: PagePart[]; links: string[] } {
  const env: { references?: Record<string, { title: string; href: string }> } = {};
  const tokens = md.parse(markdown, env), lines = markdown.split("\n");
  const parts: PagePart[] = [], links: string[] = [];
  let from = 0;
  const text = (to: number) => { const t = withoutImages(lines.slice(from, to)); if (t.trim()) parts.push({ text: t }); };
  tokens.forEach((t, i) => {
    if (t.type !== "inline") return;
    const kids = t.children ?? [], images = kids.filter(k => k.type === "image");
    if (images.length && tokens[i - 1]?.level === 0 && tokens[i - 1].type === "paragraph_open" && tokens[i - 1].map && kids.every(k => k.type === "image" || k.type === "softbreak" || !k.content.trim() && k.type === "text")) {
      text(tokens[i - 1].map![0]);
      from = tokens[i - 1].map![1];
      for (const k of images) parts.push({ image: String(k.attrGet("src") ?? ""), alt: k.content });
      return;
    }
    for (const k of kids) if (k.type === "link_open") links.push(String(k.attrGet("href") ?? ""));
  });
  text(lines.length);
  // A link defined at the end of the page has to work in every part.
  const refs = Object.entries(env.references ?? {}).map(([k, r]) => `[${k}]: <${r.href}>`).join("\n");
  return { parts: refs && parts.length > 1 ? parts.map(p => "text" in p ? { text: p.text + "\n\n" + refs } : p) : parts, links };
}
/** A picture in the middle of a sentence leaves its description. */
function withoutImages(lines: string[]): string {
  let fence = "";
  return lines.map(line => {
    const mark = /^\s*(```|~~~)/.exec(line)?.[1];
    if (mark) { fence = fence ? (fence === mark ? "" : fence) : mark; return line; }
    return fence ? line : line.replace(/!\[([^\]]*)\]\((?:[^()]|\([^()]*\))*\)/g, "$1");
  }).join("\n");
}

export const isExternal = (href: string) => /^[a-z][a-z\d+.-]*:/i.test(href) || href.startsWith("//");
/** A path inside the import, seen from the page that names it. */
export function resolvePath(base: string, href: string): { path: string; anchor?: string } {
  const [, rawPath, hash] = /^([^?#]*)(?:\?[^#]*)?(?:#(.*))?$/s.exec(href) ?? ["", href, ""];
  const decode = (s: string) => { try { return decodeURIComponent(s); } catch { return s; } };
  const anchor = hash ? decode(hash) : undefined;
  if (!rawPath) return { path: base, anchor };
  const out = rawPath.startsWith("/") ? [] : base.split("/").slice(0, -1);
  for (const part of decode(rawPath).replace(/\\/g, "/").split("/")) {
    if (part === "..") out.pop();
    else if (part && part !== ".") out.push(part);
  }
  return { path: out.join("/"), anchor };
}
export function pageAt(s: Snapshot, path: string): Page | undefined {
  const want = path.toLowerCase();
  return s.pages.find(p => p.path === path) ?? s.pages.find(p => p.path.toLowerCase() === want || p.path.toLowerCase() === want + "/readme.md");
}
export const mediaAt = (s: Snapshot, path: string): Media | undefined => s.media.find(m => m.path === path) ?? s.media.find(m => m.path.toLowerCase() === path.toLowerCase());

const slug = (s: string) => s.toLowerCase().replace(/[^\p{L}\p{N}\s_-]/gu, "").trim().replace(/\s/g, "-");
const loose = (s: string) => slug(s).replace(/[-_]+/g, "-");
/** The heading an address names. Addresses written for GitHub are spelled its way. */
export const headingAt = (page: Page, anchor: string) =>
  page.headings.find(h => h.id === anchor) ?? page.headings.find(h => slug(h.title) === anchor.toLowerCase()) ?? page.headings.find(h => loose(h.title) === loose(anchor));
