// Line by line comparison of two versions of a page.
export type Change = "same" | "added" | "removed";
export interface Piece { text: string; changed: boolean }
export interface Line { change: Change; text: string; /** Line numbers in the older and the newer text. */ old?: number; new?: number; /** Which words changed, when the line has a counterpart. */ pieces?: Piece[] }
export interface Block { /** Lines without a change that are left out here. */ skipped: Line[] | null; lines: Line[] }

/** Steps after which two texts count as completely different. Keeps a rewritten page from freezing the window. */
const MAX_STEPS = 1500;

/** Myers' shortest edit script, as runs over two lists. */
export function diff<T>(a: T[], b: T[]): { change: Change; a: number; b: number }[] {
  let start = 0, endA = a.length, endB = b.length;
  while (start < endA && start < endB && a[start] === b[start]) start++;
  while (endA > start && endB > start && a[endA - 1] === b[endB - 1]) { endA--; endB--; }
  const out: { change: Change; a: number; b: number }[] = [];
  for (let i = 0; i < start; i++) out.push({ change: "same", a: i, b: i });
  // One at a time: a long page has more lines than a call can have arguments.
  for (const c of middle(a, b, start, endA, endB)) out.push(c);
  for (let i = 0; i < a.length - endA; i++) out.push({ change: "same", a: endA + i, b: endB + i });
  return out;
}
function middle<T>(a: T[], b: T[], start: number, endA: number, endB: number) {
  const n = endA - start, m = endB - start, max = Math.min(n + m, MAX_STEPS);
  const v = new Int32Array(2 * max + 3), trace: Int32Array[] = [], mid = max + 1;
  let steps = -1;
  search: for (let d = 0; d <= max; d++) {
    trace.push(v.slice(mid - d - 1, mid + d + 2));
    for (let k = -d; k <= d; k += 2) {
      let x = k === -d || (k !== d && v[mid + k - 1] < v[mid + k + 1]) ? v[mid + k + 1] : v[mid + k - 1] + 1;
      while (x < n && x - k < m && a[start + x] === b[start + x - k]) x++;
      v[mid + k] = x;
      if (x >= n && x - k >= m) { steps = d; break search; }
    }
  }
  const out: { change: Change; a: number; b: number }[] = [];
  if (steps < 0) {
    for (let i = 0; i < n; i++) out.push({ change: "removed", a: start + i, b: start });
    for (let i = 0; i < m; i++) out.push({ change: "added", a: endA, b: start + i });
    return out;
  }
  let x = n, y = m;
  for (let d = steps; d >= 0 && (x > 0 || y > 0); d--) {
    const row = trace[d], at = (k: number) => row[k + d + 1], k = x - y;
    const before = k === -d || (k !== d && at(k - 1) < at(k + 1)) ? k + 1 : k - 1;
    const px = d ? at(before) : 0, py = d ? px - before : 0;
    while (x > px && y > py && x > 0 && y > 0) out.push({ change: "same", a: start + --x, b: start + --y });
    if (!d) break;
    if (x > px) out.push({ change: "removed", a: start + --x, b: start + y });
    else if (y > py) out.push({ change: "added", a: start + x, b: start + --y });
  }
  return out.reverse();
}

const split = (s: string) => s.match(/\s+|[\p{L}\p{N}]+|[^\s\p{L}\p{N}]/gu) ?? [];
/** The words that differ between two lines. Undefined when too little is alike for that to help. */
export function wordChanges(before: string, after: string): [Piece[], Piece[]] | undefined {
  const a = split(before), b = split(after), left: Piece[] = [], right: Piece[] = [];
  const add = (list: Piece[], text: string, changed: boolean) => { const last = list.at(-1); if (last?.changed === changed) last.text += text; else list.push({ text, changed }); };
  let same = 0;
  for (const c of diff(a, b)) {
    if (c.change !== "added") add(left, a[c.a], c.change === "removed");
    if (c.change !== "removed") add(right, b[c.b], c.change === "added");
    if (c.change === "same") same += a[c.a].trim().length;
  }
  return same * 2.5 >= Math.max(before.trim().length, after.trim().length) ? [left, right] : undefined;
}

export function compareLines(before: string, after: string): Line[] {
  const text = (s: string) => s.replace(/\r\n?/g, "\n").replace(/\n+$/, "").split("\n");
  const a = before ? text(before) : [], b = after ? text(after) : [];
  // Within one change, everything removed comes before everything added.
  const lines: Line[] = [];
  let added: Line[] = [];
  const flush = () => { for (const l of added) lines.push(l); added = []; };
  for (const c of diff(a, b)) {
    if (c.change === "added") { added.push({ change: "added", text: b[c.b], new: c.b + 1 }); continue; }
    if (c.change === "same") { flush(); lines.push({ change: "same", text: a[c.a], old: c.a + 1, new: c.b + 1 }); }
    else lines.push({ change: "removed", text: a[c.a], old: c.a + 1 });
  }
  flush();
  for (let i = 0; i < lines.length;) {
    if (lines[i].change === "same") { i++; continue; }
    const from = i;
    while (lines[i]?.change === "removed") i++;
    const mid = i;
    while (lines[i]?.change === "added") i++;
    if (mid - from !== i - mid) continue;
    for (let j = 0; j < mid - from; j++) {
      const pair = wordChanges(lines[from + j].text, lines[mid + j].text);
      if (pair) [lines[from + j].pieces, lines[mid + j].pieces] = pair;
    }
  }
  return lines;
}

export const counts = (lines: Line[]) => ({ added: lines.filter(l => l.change === "added").length, removed: lines.filter(l => l.change === "removed").length });

/** Folds long stretches without a change, keeping a few lines around each change. */
export function blocks(lines: Line[], around = 3): Block[] {
  const near = new Uint8Array(lines.length);
  lines.forEach((l, i) => { if (l.change !== "same") near.fill(1, Math.max(0, i - around), Math.min(lines.length, i + around + 1)); });
  const out: Block[] = [];
  for (let i = 0; i < lines.length;) {
    let j = i;
    while (j < lines.length && near[j] === near[i]) j++;
    const run = lines.slice(i, j);
    out.push(near[i] || run.length < 3 ? { skipped: null, lines: run } : { skipped: run, lines: [] });
    i = j;
  }
  return out;
}
