// Which recipe comes before which, how a profession is laid out by rank, and what a rank changes.
// Everything here is pure and safe against recipes that need each other.
import type { Basis, DesignRecord, Edge, RankRow, Snapshot } from "./types";

/** `from` has to be made or known before `to`. `item` is what is handed over. */
export interface Link { from: string; to: string; item?: string; basis: Basis }
interface Tie { id: string; basis: Basis }
export interface Index {
  records: Map<string, DesignRecord>;
  recipes: DesignRecord[];
  ids: Set<string>;
  professions: { name: string; id?: string; recipes: DesignRecord[] }[];
  professionOf: Map<string, string>;
  /** Item → recipes that make it, item → recipes that use it, and the other way round. */
  makers: Map<string, Tie[]>; users: Map<string, Tie[]>; inputs: Map<string, Tie[]>; outputs: Map<string, Tie[]>;
  /** Recipe → recipe, stated by `requires` and `teaches`. */
  direct: Map<string, Tie[]>; directAfter: Map<string, Tie[]>;
  /** Anything else a recipe states it requires: a quest, a place, a tool, another profession. */
  conditions: Map<string, Tie[]>;
  drops: Map<string, Edge[]>;
}

export const NO_PROFESSION = "";
const DOUBT: Record<Basis, number> = { source: 0, forecast: 1, hypothesis: 2, name: 3 };
const weaker = (a: Basis, b: Basis) => DOUBT[a] >= DOUBT[b] ? a : b;
const text = new Intl.Collator("en", { sensitivity: "base", numeric: true });
export const byRank = (a: DesignRecord, b: DesignRecord) => (a.rank ?? Infinity) - (b.rank ?? Infinity) || text.compare(a.title, b.title) || (a.id < b.id ? -1 : 1);

function tie(map: Map<string, Tie[]>, key: string, id: string, basis: Basis) {
  const list = map.get(key);
  if (!list) { map.set(key, [{ id, basis }]); return; }
  const old = list.find(t => t.id === id);
  if (!old) list.push({ id, basis });
  else if (DOUBT[basis] < DOUBT[old.basis]) old.basis = basis; // Two statements: the surer one counts.
}

export function buildIndex(snapshot: Pick<Snapshot, "records" | "edges">): Index {
  const records = new Map(snapshot.records.map(r => [r.id, r]));
  const making = new Set(snapshot.edges.filter(e => e.rel === "makes").map(e => e.from));
  const recipes = snapshot.records.filter(r => r.kind !== "profession" && (r.kind === "recipe" || r.kind === "process" || !!r.needs || making.has(r.id))).sort(byRank);
  const ids = new Set(recipes.map(r => r.id));
  const ix: Index = {
    records, recipes, ids, professions: [], professionOf: new Map(), makers: new Map(), users: new Map(), inputs: new Map(), outputs: new Map(),
    direct: new Map(), directAfter: new Map(), conditions: new Map(), drops: new Map(),
  };
  const professionIds = new Map(snapshot.records.filter(r => r.kind === "profession").map(r => [r.title, r.id]));
  const taught = new Map<string, string>();
  const stated = new Set<string>();
  const direct = (from: string, to: string, basis: Basis) => { if (from !== to) { tie(ix.direct, to, from, basis); tie(ix.directAfter, from, to, basis); } };
  const input = (item: string, recipe: string, basis: Basis) => { stated.add(item + "\n" + recipe); tie(ix.inputs, recipe, item, basis); tie(ix.users, item, recipe, basis); };
  for (const e of snapshot.edges) {
    if (e.rel === "makes" && ids.has(e.from)) { tie(ix.makers, e.to, e.from, e.basis); tie(ix.outputs, e.from, e.to, e.basis); }
    else if (e.rel === "inputTo" && ids.has(e.to)) input(e.from, e.to, e.basis);
    else if (e.rel === "requires" && ids.has(e.from)) { if (ids.has(e.to)) direct(e.to, e.from, e.basis); else tie(ix.conditions, e.from, e.to, e.basis); }
    else if (e.rel === "teaches" && ids.has(e.to)) {
      const by = records.get(e.from);
      if (by?.kind === "profession") taught.set(e.to, by.title);
      else if (ids.has(e.from)) direct(e.from, e.to, e.basis);
      else tie(ix.conditions, e.to, e.from, e.basis);
    } else if (e.rel === "drops") { const list = ix.drops.get(e.to); if (list) list.push(e); else ix.drops.set(e.to, [e]); }
  }
  const groups = new Map<string, DesignRecord[]>([...professionIds.keys()].map(name => [name, []]));
  for (const r of recipes) {
    for (const n of r.needs ?? []) if (n.record && !stated.has(n.record + "\n" + r.id)) input(n.record, r.id, "source");
    const name = r.profession || taught.get(r.id) || NO_PROFESSION;
    ix.professionOf.set(r.id, name);
    const list = groups.get(name);
    if (list) list.push(r); else groups.set(name, [r]);
  }
  ix.professions = [...groups].map(([name, list]) => ({ name, id: professionIds.get(name), recipes: list }))
    .sort((a, b) => +(a.name === NO_PROFESSION) - +(b.name === NO_PROFESSION) || text.compare(a.name, b.name));
  return ix;
}

function links(ix: Index, id: string, up: boolean): Link[] {
  const found = new Map<string, Link>();
  const add = (other: string, basis: Basis, item?: string) => {
    if (other === id) return; // A recipe that uses some of what it makes doesn't come before itself.
    const key = other + "\n" + (item ?? "");
    if (!found.has(key)) found.set(key, up ? { from: other, to: id, item, basis } : { from: id, to: other, item, basis });
  };
  for (const i of (up ? ix.inputs : ix.outputs).get(id) ?? []) for (const r of (up ? ix.makers : ix.users).get(i.id) ?? []) add(r.id, weaker(i.basis, r.basis), i.id);
  for (const d of (up ? ix.direct : ix.directAfter).get(id) ?? []) add(d.id, d.basis);
  return [...found.values()];
}
/** Recipes that make this one's ingredients, or that it says it requires. */
export const before = (ix: Index, id: string) => links(ix, id, true);
export const after = (ix: Index, id: string) => links(ix, id, false);

export interface Chain { /** Steps away from the start, nearest first. */ steps: Map<string, number>; links: Link[]; /** There is more than was followed. */ cut: boolean }
export function chain(ix: Index, id: string, up: boolean, limit = 150): Chain {
  const steps = new Map([[id, 0]]);
  const out: Link[] = [];
  let cut = false;
  const queue = [id];
  for (let i = 0; i < queue.length; i++) {
    for (const l of links(ix, queue[i], up)) {
      const next = up ? l.from : l.to;
      if (!steps.has(next)) {
        if (steps.size > limit) { cut = true; continue; }
        steps.set(next, steps.get(queue[i])! + 1);
        queue.push(next);
      }
      out.push(l);
    }
  }
  return { steps, links: out, cut };
}

/** How many steps have to come first, within the given recipes only. Recipes in a circle don't wait for each other. */
export function depths(ix: Index, ids: Iterable<string>): Map<string, number> {
  const inside = new Set(ids);
  // Items are stops of their own, so a common ingredient costs makers + users and not makers × users.
  const next = new Map<string, string[]>(), waiting = new Map<string, number>(), depth = new Map<string, number>();
  const join = (a: string, b: string) => { const l = next.get(a); if (l) l.push(b); else next.set(a, [b]); waiting.set(b, (waiting.get(b) ?? 0) + 1); };
  const items = new Set<string>();
  for (const id of inside) {
    for (const d of ix.direct.get(id) ?? []) if (inside.has(d.id)) join("r" + d.id, "r" + id);
    const made = new Set((ix.outputs.get(id) ?? []).map(o => o.id));
    for (const i of ix.inputs.get(id) ?? []) if (!made.has(i.id)) { items.add(i.id); join("i" + i.id, "r" + id); }
  }
  for (const item of items) for (const m of ix.makers.get(item) ?? []) if (inside.has(m.id)) join("r" + m.id, "i" + item);
  const all = [...[...inside].map(id => "r" + id), ...[...items].map(i => "i" + i)];
  const queue = all.filter(n => !waiting.get(n));
  const done = new Set(queue);
  const run = (from: number) => {
    for (let i = from; i < queue.length; i++) {
      const n = queue[i], d = depth.get(n) ?? 0, step = n[0] === "i" ? 0 : 1;
      for (const m of next.get(n) ?? []) {
        if (done.has(m)) continue;
        depth.set(m, Math.max(depth.get(m) ?? 0, d + step));
        waiting.set(m, waiting.get(m)! - 1);
        if (!waiting.get(m)) { done.add(m); queue.push(m); }
      }
    }
  };
  run(0);
  // Whatever is left is in, or behind, a circle. Open it at the first one and go on.
  for (const n of all) if (!done.has(n)) { done.add(n); queue.push(n); run(queue.length - 1); }
  return new Map([...inside].map(id => [id, depth.get("r" + id) ?? 0]));
}

/** Columns that end at `id`. Every recipe stands as close as possible to what it is needed for. */
export function columnsTo(ix: Index, id: string, ids: string[], ties: Link[]): Map<string, number> {
  const depth = depths(ix, ids), last = Math.max(0, ...depth.values()), column = new Map([[id, last]]);
  const next = new Map<string, string[]>();
  // In a circle, one line points back. It has no say in the order.
  for (const l of ties) if (depth.has(l.from) && depth.get(l.to)! > depth.get(l.from)!) { const list = next.get(l.from); if (list) list.push(l.to); else next.set(l.from, [l.to]); }
  for (const x of [...ids].sort((a, b) => depth.get(b)! - depth.get(a)!)) if (x !== id) column.set(x, Math.min(last - 1, ...(next.get(x) ?? []).map(n => (column.get(n) ?? last) - 1)));
  const first = Math.min(...column.values());
  return new Map([...column].map(([k, v]) => [k, v - first]));
}

export interface Ingredient {
  name: string; item?: string; count?: number; weight?: number;
  /** Part of the stock's quality this one stands for, 0–1. Unknown as long as any weight is. */
  share?: number;
  basis: Basis; makers: Link[]; drops: Edge[];
}
export function shares(weights: (number | undefined)[]): (number | undefined)[] {
  const known = weights.every((w): w is number => typeof w === "number" && Number.isFinite(w) && w >= 0);
  const sum = known ? weights.reduce((a, b) => a + b, 0) : 0;
  return weights.map(w => sum > 0 ? w! / sum : undefined);
}
export function ingredients(ix: Index, id: string): Ingredient[] {
  const r = ix.records.get(id);
  const ups = before(ix, id), inputs = ix.inputs.get(id) ?? [];
  const list: Ingredient[] = (r?.needs ?? []).map(n => ({
    name: n.name, item: n.record, count: n.count, weight: n.qualityWeight, basis: inputs.find(i => i.id === n.record)?.basis ?? "source",
    makers: n.record ? ups.filter(l => l.item === n.record) : [], drops: ix.drops.get(n.record ?? "") ?? [],
  }));
  const named = new Set(list.map(n => n.item));
  for (const i of inputs) if (!named.has(i.id)) list.push({ name: ix.records.get(i.id)?.title ?? i.id, item: i.id, basis: i.basis, makers: ups.filter(l => l.item === i.id), drops: ix.drops.get(i.id) ?? [] });
  shares(list.map(n => n.weight)).forEach((s, i) => { list[i].share = s; });
  return list;
}

/** Work that belongs to other professions, anywhere on the way to this recipe. */
export function otherProfessions(ix: Index, id: string, up = chain(ix, id, true)): { name: string; recipes: DesignRecord[] }[] {
  const own = ix.professionOf.get(id), found = new Map<string, DesignRecord[]>();
  for (const other of up.steps.keys()) {
    const name = ix.professionOf.get(other)!;
    if (other === id || name === own) continue;
    const r = ix.records.get(other)!, list = found.get(name);
    if (list) list.push(r); else found.set(name, [r]);
  }
  return [...found].map(([name, recipes]) => ({ name, recipes: recipes.sort(byRank) })).sort((a, b) => text.compare(a.name, b.name));
}

export function matches(r: DesignRecord, query: string): boolean {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (!words.length) return true;
  const hay = [r.title, r.id, r.station, r.tool, r.minigame, ...(r.needs ?? []).map(n => n.name), ...(r.tags ?? [])].join("\n").toLowerCase();
  return words.every(w => hay.includes(w));
}

// ---- ranks ----------------------------------------------------------------------------------------------
export interface Band { title: string; from: number; to: number | null }
/** Spans of ranks that share a title. Without titles, spans of 20. */
export function bands(ranks: RankRow[], recipes: DesignRecord[]): Band[] {
  const rows = sorted(ranks);
  const out: Band[] = [];
  if (rows.some(r => r.title)) {
    for (const r of rows) {
      const last = out.at(-1);
      if (last && last.title === r.title) last.to = r.rank; else out.push({ title: r.title, from: r.rank, to: r.rank });
    }
    out.forEach((b, i) => { if (out[i + 1]) b.to = out[i + 1].from - 1; });
    return out;
  }
  const spans = new Set(recipes.flatMap(r => r.rank === undefined ? [] : [Math.floor(r.rank / 20) * 20]));
  return [...spans].sort((a, b) => a - b).map(from => ({ title: "", from, to: from + 19 }));
}
export const sorted = (ranks: RankRow[]) => [...ranks].sort((a, b) => a.rank - b.rank);
const bandOf = (list: Band[], rank: number | undefined) => {
  if (rank === undefined || !list.length) return -1;
  let at = 0;
  list.forEach((b, i) => { if (rank >= b.from) at = i; });
  return at;
};

export interface Milestone { rank: number; changes: string[]; recipes: DesignRecord[] }
/** Ranks where the title, the rounds or the batch changes, or where recipes become possible. */
export function milestones(ranks: RankRow[], recipes: DesignRecord[]): Milestone[] {
  const at = new Map<number, Milestone>();
  const get = (rank: number) => { let m = at.get(rank); if (!m) at.set(rank, m = { rank, changes: [], recipes: [] }); return m; };
  const rows = sorted(ranks);
  rows.forEach((r, i) => {
    const p = rows[i - 1];
    if (!p) return;
    if (r.title !== p.title) get(r.rank).changes.push(`Title: ${r.title || "none"}`);
    if (r.bowls !== p.bowls) get(r.rank).changes.push(`Rounds: ${p.bowls} to ${r.bowls}`);
    if (r.batch !== p.batch) get(r.rank).changes.push(`Batch: ${p.batch} to ${r.batch}`);
  });
  for (const r of recipes) if (r.rank !== undefined) get(r.rank).recipes.push(r);
  return [...at.values()].sort((a, b) => a.rank - b.rank);
}
/** A multiplier against rank 0, in words. What it is compared with stands next to it. */
export function against(value: number, less: string, more: string): string {
  if (!Number.isFinite(value)) return "Not stated";
  const percent = Math.round(Math.abs(1 - value) * 100);
  return !percent ? "Same as a beginner" : `${percent}% ${value < 1 ? less : more}`;
}
/** What the first and the last ten ranks change, to show how the gain shrinks. Null if there are too few ranks. */
export function gains(ranks: RankRow[], key: "cap" | "time" | "fatigue"): { first: number; last: number; span: number; end: number } | null {
  const rows = sorted(ranks);
  if (rows.length < 4) return null;
  const start = rows[0].rank, end = rows.at(-1)!.rank, span = Math.min(10, Math.floor((end - start) / 2));
  const value = (rank: number) => rows.find(r => r.rank === rank)?.[key] ?? NaN;
  const first = value(start + span) - value(start), last = value(end) - value(end - span);
  return Number.isFinite(first) && Number.isFinite(last) ? { first, last, span, end } : null;
}

// ---- what if --------------------------------------------------------------------------------------------
/** Average quality, weighted by the quality weights. Null without any weight. */
export function stockQuality(parts: { weight: number; quality: number }[]): number | null {
  const sum = parts.reduce((s, p) => s + p.weight, 0);
  return sum > 0 ? parts.reduce((s, p) => s + p.weight * p.quality, 0) / sum : null;
}
/** Not from any source: Council's own stand-in, always shown as a forecast together with its formula. */
export function gradeForecast(cap: number, stock: number, work: number, stockPercent: number): { mixed: number; value: number; capped: boolean } {
  const mixed = (stock * stockPercent + work * (100 - stockPercent)) / 100;
  return { mixed, value: Math.min(cap, mixed), capped: mixed > cap };
}

// ---- the tree -------------------------------------------------------------------------------------------
export const NODE = { w: 186, h: 42, gap: 8, column: 40, band: 34, head: 30, top: 58 };
const SHOWN = 5, STEP = 30, GROUPS = 9, DEEP = 5;
export interface TreeGroup { key: string; label: string; x: number; y: number; count: number; hidden: number; open: boolean; /** Where the "more" button goes. */ moreY: number }
export interface Tree {
  bands: { key: string; title: string; note: string; x: number; w: number; count: number }[];
  groups: TreeGroup[];
  nodes: { record: DesignRecord; x: number; y: number; group: string }[];
  width: number; height: number;
}
/** Bands of ranks side by side. Within a band, a recipe stands to the right of what it needs, and recipes are
 *  grouped by station. Large groups show a few; `open` says how many times more were asked for; `keep` is never hidden. */
export function layout(ix: Index, recipes: DesignRecord[], ranks: Band[], open: Record<string, number> = {}, keep: ReadonlySet<string> = new Set()): Tree {
  const tree: Tree = { bands: [], groups: [], nodes: [], width: 0, height: 0 };
  const several = new Set(recipes.map(r => ix.professionOf.get(r.id))).size > 1;
  const inBand = new Map<number, DesignRecord[]>();
  for (const r of recipes) { const b = bandOf(ranks, r.rank); const l = inBand.get(b); if (l) l.push(r); else inBand.set(b, [r]); }
  let x = 0;
  for (const b of [...inBand.keys()].sort((a, c) => (a < 0 ? Infinity : a) - (c < 0 ? Infinity : c))) {
    const list = inBand.get(b)!, depth = depths(ix, list.map(r => r.id)), band = ranks[b], start = x;
    const columns = new Map<number, Map<string, DesignRecord[]>>();
    for (const r of list) {
      const d = Math.min(DEEP, depth.get(r.id)!);
      let groups = columns.get(d);
      if (!groups) columns.set(d, groups = new Map());
      const place = !r.station ? "Station not stated" : isNone(r.station) ? "No station" : r.station;
      const label = several ? `${ix.professionOf.get(r.id) || "No profession"}, ${place}` : place;
      const l = groups.get(label);
      if (l) l.push(r); else groups.set(label, [r]);
    }
    for (const d of [...columns.keys()].sort((a, c) => a - c)) {
      let entries = [...columns.get(d)!].sort((a, c) => c[1].length - a[1].length || text.compare(a[0], c[0]));
      if (entries.length > GROUPS) entries = [...entries.slice(0, GROUPS - 1), ["Other stations", entries.slice(GROUPS - 1).flatMap(e => e[1]).sort(byRank)]];
      let y = NODE.top;
      for (const [label, all] of entries) {
        const key = `${b}/${d}/${label}`, more = open[key] ?? 0;
        // One leftover isn't worth a button.
        const limit = more ? SHOWN + more * STEP : all.length <= SHOWN + 1 ? all.length : SHOWN;
        const shown = all.filter((r, i) => i < limit || keep.has(r.id));
        const group: TreeGroup = { key, label, x, y, count: all.length, hidden: all.length - shown.length, open: more > 0, moreY: 0 };
        y += NODE.head;
        for (const record of shown) { tree.nodes.push({ record, x, y, group: key }); y += NODE.h + NODE.gap; }
        group.moreY = y;
        if (group.hidden || more) y += 34;
        tree.groups.push(group);
        y += 12;
      }
      tree.height = Math.max(tree.height, y);
      x += NODE.w + NODE.column;
    }
    x += NODE.band - NODE.column;
    tree.bands.push({
      key: String(b), x: start, w: x - NODE.band - start, count: list.length,
      title: !band ? "Rank not stated" : band.title || `Rank ${band.from} to ${band.to}`,
      note: !band ? "" : !band.title ? "" : band.to === null || band.to === band.from ? `Rank ${band.from}` : `Rank ${band.from} to ${band.to}`,
    });
  }
  tree.width = Math.max(0, x - NODE.band);
  return tree;
}
/** Lines between the shown recipes. */
export function treeLinks(ix: Index, nodes: Tree["nodes"], limit = 600): Link[] {
  const shown = new Set(nodes.map(n => n.record.id)), out: Link[] = [], seen = new Set<string>();
  for (const id of shown) for (const l of before(ix, id)) {
    const key = l.from + "\n" + l.to;
    if (!shown.has(l.from) || seen.has(key)) continue;
    seen.add(key);
    out.push(l);
    if (out.length >= limit) return out;
  }
  return out;
}

export const isNone = (v: string | undefined) => v !== undefined && /^(none|no|-|—|)$/i.test(v.trim());

// ---- presets --------------------------------------------------------------------------------------------
export interface Filters { professions: string[]; q: string; view: "tree" | "list"; rank: number; compare: number | null }
/** Reads remembered or saved filters of any age. Whatever doesn't fit is left at its default. */
export function readFilters(value: unknown, ix: Index): Filters {
  const v = (value && typeof value === "object" ? value : {}) as Record<string, unknown>;
  const names = new Set(ix.professions.map(p => p.name));
  const chosen = Array.isArray(v.professions) ? [...new Set(v.professions)].filter((p): p is string => typeof p === "string" && names.has(p)) : [];
  const fullest = ix.professions.reduce<Index["professions"][number] | null>((a, p) => !a || p.recipes.length > a.recipes.length ? p : a, null);
  return {
    professions: chosen.length || !fullest ? chosen : [fullest.name],
    q: typeof v.q === "string" ? v.q : "", view: v.view === "list" ? "list" : "tree",
    rank: Number.isFinite(v.rank) ? v.rank as number : 0, compare: Number.isFinite(v.compare) ? v.compare as number : null,
  };
}
