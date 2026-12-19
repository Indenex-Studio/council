/** A plain-text question with a list of choices at the end of a reply ("Where should…?" then bullets):
 * the choices, so they can be offered as buttons. Empty when there isn't one. */
export function questionOptions(text: string): string[] {
  const lines = text.split("\n");
  let q = -1;
  for (let i = lines.length - 1; i >= 0; i--) {
    if (/\?\s*(\*\*)?\s*$/.test(lines[i]) && !/^\s*([-*•]|\d+[.)])\s+/.test(lines[i])) {
      q = i;
      break;
    }
  }
  if (q < 0) return [];
  const opts: string[] = [];
  for (const l of lines.slice(q + 1)) {
    if (!l.trim()) continue;
    const m = l.match(/^\s*(?:[-*•]|\d+[.)]|[A-Da-d][.)])\s+(.+)$/);
    if (!m) return [];
    const o = m[1].replace(/\*\*|__|`/g, "").replace(/\s*\((?:recommended|default)\)\s*$/i, "").trim();
    if (!o || o.length > 200) return [];
    opts.push(o);
  }
  return opts.length >= 2 && opts.length <= 6 ? opts : [];
}
