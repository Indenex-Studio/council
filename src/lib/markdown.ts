// Model output → safe HTML. markdown-it never passes raw HTML through (html: false), and DOMPurify
// sanitizes the result again with a strict allowlist. Nothing a model writes can add scripts, styles,
// iframes, forms or event handlers to the app's own page.
import MarkdownIt from "markdown-it";
import DOMPurify from "dompurify";

const md = new MarkdownIt({ html: false, linkify: true, breaks: false, typographer: false });

const ALLOWED_TAGS = [
  "p", "br", "hr", "strong", "em", "del", "s", "code", "pre", "blockquote", "ul", "ol", "li",
  "h1", "h2", "h3", "h4", "h5", "h6", "table", "thead", "tbody", "tr", "th", "td", "a",
];

// A small in-memory cache for switching back to recent messages. Only sanitized output
// is reused. Avoid retaining very large replies or every prefix of a long stream.
const recent = new Map<string, string>();
export function renderMarkdown(src: string, cache = true): string {
  const prior = recent.get(src);
  if (prior !== undefined) return prior;
  const html = md.render(src);
  const safe = DOMPurify.sanitize(html, {
    ALLOWED_TAGS,
    ALLOWED_ATTR: ["href", "title", "class", "align"],
    ALLOWED_URI_REGEXP: /^(?:https?:|mailto:|#)/i,
  });
  if (cache && src.length + safe.length <= 16384) {
    if (recent.size >= 160) recent.delete(recent.keys().next().value!);
    recent.set(src, safe);
  }
  return safe;
}

/** Fenced code blocks in a reply, for "Open as artifact" (milestone 4) and copy buttons. */
export function codeBlocks(src: string): { lang: string; code: string }[] {
  return md
    .parse(src, {})
    .filter((t) => t.type === "fence")
    .map((t) => ({ lang: t.info.trim().split(/\s+/)[0] ?? "", code: t.content }));
}
