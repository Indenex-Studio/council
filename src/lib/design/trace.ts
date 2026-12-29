// Follows links between records: where something comes from, what it leads to, and what one piece takes in total.
// Source files can contain circles (leather mends leather), so every walk here is guarded against them.
import type { DesignRecord, Edge, Rel } from "./types";

/** What a walk needs. A Studio has this shape. */
export interface World { byId: ReadonlyMap<string, DesignRecord>; out: ReadonlyMap<string, Edge[]>; in: ReadonlyMap<string, Edge[]> }
export type Direction = "up" | "down";

/** These are written against the flow: a recipe leads to the profession that teaches it, a place leads to its monsters. */
const AGAINST: ReadonlySet<Rel> = new Set(["teaches", "requires", "locatedIn"]);
export const flow = (e: Edge): [string, string] => AGAINST.has(e.rel) ? [e.to, e.from] : [e.from, e.to];

/** Stated by a source, and neither end is only a proposal. */
export function isProven(world: World, e: Edge): boolean {
  return e.basis === "source" && world.byId.get(e.from)?.state !== "proposal" && world.byId.get(e.to)?.state !== "proposal";
}

const WORDS: Record<Rel, [string, string]> = { // with the flow, against the flow
  drops: ["Drops", "Dropped by"], inputTo: ["Goes into", "Needs"], makes: ["Makes", "Made by"], refinesTo: ["Refines to", "Refined from"],
  hasEffect: ["Has the effect", "Effect of"], usedBy: ["Used by", "Uses"], canBeUsedIn: ["Can be used in", "Can use"],
  requires: ["Needed for", "Requires"], teaches: ["Taught by", "Teaches"], locatedIn: ["Home of", "Found in"], relatedTo: ["May relate to", "May relate to"],
};
export const words = (rel: Rel, d: Direction) => WORDS[rel][d === "down" ? 0 : 1];

/** Everything reachable from `start`, parents before children. Links that would close a circle are left out and listed. */
export function ordered(start: string, next: (id: string) => readonly string[]): { order: string[]; back: Set<string> } {
  const open = new Set<string>(), done = new Set<string>(), back = new Set<string>(), post: string[] = [];
  const stack = [{ id: start, next: next(start), i: 0 }];
  open.add(start);
  while (stack.length) {
    const at = stack[stack.length - 1];
    if (at.i === at.next.length) {
      stack.pop();
      open.delete(at.id);
      done.add(at.id);
      post.push(at.id);
      continue;
    }
    const id = at.next[at.i++];
    if (open.has(id)) back.add(link(at.id, id));
    else if (!done.has(id)) { open.add(id); stack.push({ id, next: next(id), i: 0 }); }
  }
  return { order: post.reverse(), back };
}
export const link = (from: string, to: string) => from + "\u0000" + to;

export interface TraceNode { id: string; column: number; row: number; /** Steps from the centre. */ steps: number; side: Direction | "centre" }
export interface TraceLink { from: string; to: string; edge: Edge; proven: boolean; /** Leads back to an earlier column, so it closes a circle. */ circle: boolean }
export interface Trace { nodes: TraceNode[]; links: TraceLink[]; /** Records next to a drawn one that were left out. */ more: { id: string; direction: Direction; count: number }[]; /** Links to records the files don't contain. */ broken: number }

export function trace(world: World, centre: string, { up = 2, down = 2, limit = 60, each = 10 } = {}): Trace {
  const nodes = new Map<string, TraceNode>([[centre, { id: centre, column: 0, row: 0, steps: 0, side: "centre" }]]);
  const more: Trace["more"] = [], missing = new Set<string>();
  let broken = 0;
  if (!world.byId.has(centre)) return { nodes: [], links: [], more, broken };
  const around = (id: string, d: Direction) => {
    const ends = new Map<string, boolean>();
    for (const e of [...(world.out.get(id) ?? []), ...(world.in.get(id) ?? [])]) {
      const [from, to] = flow(e), [near, far] = d === "down" ? [from, to] : [to, from];
      if (near !== id || far === id) continue;
      if (world.byId.has(far)) ends.set(far, ends.get(far) || isProven(world, e));
      // Pages and pictures aren't records, so a mention isn't a gap.
      else if (e.rel !== "relatedTo" && !missing.has(link(id, far))) { missing.add(link(id, far)); broken++; }
    }
    const title = (x: string) => world.byId.get(x)!.title;
    return [...ends].sort((a, b) => +b[1] - +a[1] || title(a[0]).localeCompare(title(b[0]))).map(([x]) => x);
  };
  // Both directions grow in turns, so that a crowded side can't use up the room of the other.
  const edgeOf: Record<Direction, string[]> = { up: [centre], down: [centre] };
  for (let step = 1; step <= Math.max(up, down); step++) {
    for (const d of ["up", "down"] as const) {
      if (step > (d === "up" ? up : down)) continue;
      const found: string[] = [];
      for (const id of edgeOf[d]) {
        const fresh = around(id, d).filter(x => !nodes.has(x));
        const taken = fresh.slice(0, Math.max(0, Math.min(each, limit - nodes.size)));
        for (const x of taken) { nodes.set(x, { id: x, column: 0, row: 0, steps: step, side: d }); found.push(x); }
        if (fresh.length > taken.length) more.push({ id, direction: d, count: fresh.length - taken.length });
      }
      edgeOf[d] = found;
    }
  }

  const links: TraceLink[] = [];
  for (const id of nodes.keys()) {
    for (const e of world.out.get(id) ?? []) {
      const [from, to] = flow(e);
      if (nodes.has(from) && nodes.has(to) && from !== to) links.push({ from, to, edge: e, proven: isProven(world, e), circle: false });
    }
  }
  // A column is the longest way from the centre, so a line never points at its own column.
  for (const d of ["up", "down"] as const) {
    const next = new Map<string, string[]>();
    for (const l of links) {
      const [a, b] = d === "down" ? [l.from, l.to] : [l.to, l.from];
      if (nodes.get(b)!.side !== d || (a !== centre && nodes.get(a)!.side !== d)) continue;
      const list = next.get(a);
      if (list) list.push(b); else next.set(a, [b]);
    }
    const { order, back } = ordered(centre, id => next.get(id) ?? []);
    const sign = d === "down" ? 1 : -1;
    for (const id of order) for (const to of next.get(id) ?? []) {
      if (back.has(link(id, to))) continue;
      const n = nodes.get(to)!;
      n.column = sign * Math.max(Math.abs(n.column), Math.abs(nodes.get(id)!.column) + 1);
    }
  }
  const first = Math.min(...[...nodes.values()].map(n => n.column));
  for (const n of nodes.values()) n.column -= first;
  for (const l of links) l.circle = nodes.get(l.from)!.column >= nodes.get(l.to)!.column;
  arrange(nodes, links, -first);
  return { nodes: [...nodes.values()].sort((a, b) => a.column - b.column || a.row - b.row), links, more, broken };
}

/** Rows: from the centre outwards, each record goes level with what it hangs on, and columns are centred. */
function arrange(nodes: Map<string, TraceNode>, links: TraceLink[], middle: number) {
  const columns: TraceNode[][] = [], near = new Map<string, string[]>();
  for (const n of nodes.values()) (columns[n.column] ??= []).push(n);
  for (const l of links) for (const [a, b] of [[l.from, l.to], [l.to, l.from]]) near.set(a, [...(near.get(a) ?? []), b]);
  const tallest = Math.max(...columns.map(c => c.length));
  for (const i of columns.map((_, i) => i).sort((a, b) => Math.abs(a - middle) - Math.abs(b - middle))) {
    const inward = (n: TraceNode) => {
      const rows = (near.get(n.id) ?? []).map(id => nodes.get(id)!).filter(o => Math.abs(o.column - middle) < Math.abs(i - middle)).map(o => o.row);
      return rows.length ? rows.reduce((a, b) => a + b, 0) / rows.length : 0;
    };
    const level = new Map(columns[i].map(n => [n, inward(n)]));
    columns[i].sort((a, b) => level.get(a)! - level.get(b)!);
    columns[i].forEach((n, row) => { n.row = row + (tallest - columns[i].length) / 2; });
  }
}

// ---- recipes ----------------------------------------------------------------------------------------------
/** An ingredient as the files state it. An amount they don't state is null. */
export interface Need { name: string; record?: string; count: number | null; qualityWeight?: number }
/** Null: the files don't state the ingredients at all. */
export function needsOf(world: World, recipe: string): Need[] | null {
  const r = world.byId.get(recipe);
  if (r?.needs) return r.needs.map(n => ({ ...n, count: Number.isFinite(n.count) && n.count >= 0 ? n.count : null }));
  const edges = (world.in.get(recipe) ?? []).filter(e => e.rel === "inputTo");
  return edges.length ? edges.map(e => ({ name: world.byId.get(e.from)?.title ?? e.from, record: e.from, count: e.count ?? null })) : null;
}
export const productsOf = (world: World, recipe: string) => (world.out.get(recipe) ?? []).filter(e => e.rel === "makes");

const TRUST = { released: 0, implemented: 0, playtest: 1, proposal: 3 } as const;
/** Recipes that make an item, the most dependable first: in the game before proposed, stated before matched by name,
 *  not made from itself, lowest rank. */
export function makersOf(world: World, item: string): Edge[] {
  const score = (e: Edge) => {
    const r = world.byId.get(e.from);
    return (r?.state ? TRUST[r.state] : 2) * 4 + (e.basis === "source" ? 0 : 6) + (needsOf(world, e.from)?.some(n => n.record === item) ? 100 : 0);
  };
  const rank = (e: Edge) => world.byId.get(e.from)?.rank ?? Infinity;
  const makers = new Map((world.in.get(item) ?? []).filter(e => e.rel === "makes" && world.byId.has(e.from)).map(e => [e.from, e]));
  return [...makers.values()].sort((a, b) => score(a) - score(b) || (rank(a) === rank(b) ? a.from.localeCompare(b.from) : rank(a) - rank(b)));
}

/** `atLeast`: some amount on the way isn't known, or is too large to count, so the true number may be higher. */
export interface Amount { count: number; atLeast: boolean }
export interface Step extends Amount { item: string; recipe: string; runs: number; made: number; left: number; perRun: number; /** False: no yield is stated and one was counted. */ yieldKnown: boolean; proven: boolean }
export interface Raw extends Amount { key: string; name: string; record?: string;
  /** `loop`: making it needs itself. `unlinked`: no record. `unstated`: its recipe states no ingredients. `chosen`: the reader takes it as it is. */
  why: "source" | "loop" | "unlinked" | "unstated" | "chosen" }
export interface Plan { item: string; steps: Step[]; raw: Raw[]; /** Items that several recipes make, or that the reader took as they are. */ choices: { item: string; chosen: string | null; options: string[] }[] }

/** Take the item as it is instead of making it. */
export const AS_IS = "";
/** What `quantity` pieces take in total. Runs are whole: needing 3 of something that is made in twos takes 2 runs, over
 *  all the places that need it together. `item` may also be a recipe; then it is what that recipe makes. */
export function rawMaterials(world: World, item: string, quantity = 1, picks: Readonly<Record<string, string>> = {}): Plan {
  const opened = world.byId.get(item);
  if (opened?.kind === "recipe") {
    const product = productsOf(world, item).find(e => world.byId.has(e.to))?.to;
    if (product) { picks = { ...picks, [product]: item }; item = product; }
  }
  const makers = new Map<string, Edge[]>(), chosen = new Map<string, Edge | null>(), needs = new Map<string, Need[] | null>();
  const pick = (id: string): Edge | null => {
    if (chosen.has(id)) return chosen.get(id)!;
    const options = makersOf(world, id);
    makers.set(id, options);
    // A recipe that makes nothing the files name stands for its own result.
    const own: Edge | null = id === item && opened?.kind === "recipe" && opened.id === id ? { from: id, to: id, rel: "makes", basis: "source" } : null;
    const e = own ?? (picks[id] === AS_IS ? null : options.find(o => o.from === picks[id]) ?? options[0] ?? null);
    chosen.set(id, e);
    needs.set(id, e && needsOf(world, e.from));
    return e;
  };
  const { order, back } = ordered(item, id => {
    pick(id);
    return [...new Set((needs.get(id) ?? []).flatMap(n => n.record && world.byId.has(n.record) ? [n.record] : []))];
  });

  const want = new Map<string, Amount>([[item, { count: quantity, atLeast: false }]]);
  const raw = new Map<string, Raw>(), steps: Step[] = [];
  const plus = (a: Amount, count: number, atLeast: boolean): Amount => {
    const sum = a.count + count;
    return sum > Number.MAX_SAFE_INTEGER ? { count: Number.MAX_SAFE_INTEGER, atLeast: true } : { count: sum, atLeast: a.atLeast || atLeast };
  };
  const zero: Amount = { count: 0, atLeast: false };
  const take = (key: string, why: Raw["why"], a: Amount, name: string, record?: string) =>
    raw.set(key, { key, name, record, why, ...plus(raw.get(key) ?? zero, a.count, a.atLeast) });

  for (const id of order) {
    const a = want.get(id) ?? zero, e = pick(id), title = world.byId.get(id)?.title ?? id;
    if (!e) { take(id, makers.get(id)!.length ? "chosen" : "source", a, title, id); continue; }
    const stated = e.count ?? world.byId.get(e.from)?.yield, yieldKnown = stated !== undefined && stated > 0;
    const perRun = yieldKnown ? stated : 1, runs = Math.ceil(a.count / perRun), list = needs.get(id);
    steps.push({ item: id, recipe: e.from, ...a, runs, made: runs * perRun, left: runs * perRun - a.count, perRun, yieldKnown, proven: isProven(world, e) });
    if (!list) take(id, "unstated", a, title, id);
    for (const n of list ?? []) {
      const more = plus(zero, runs * (n.count ?? 0), n.count === null || a.atLeast);
      if (!n.record || !world.byId.has(n.record)) take("name:" + n.name, "unlinked", more, n.name);
      else if (back.has(link(id, n.record))) take(n.record, "loop", more, world.byId.get(n.record)!.title, n.record);
      else want.set(n.record, plus(want.get(n.record) ?? zero, more.count, more.atLeast));
    }
  }
  return {
    item, steps, raw: [...raw.values()].sort((a, b) => b.count - a.count || a.name.localeCompare(b.name)),
    choices: order.flatMap(id => (makers.get(id)?.length ?? 0) > 1 || (picks[id] === AS_IS && makers.get(id)?.length) ? [{ item: id, chosen: chosen.get(id)?.from ?? null, options: makers.get(id)!.map(o => o.from) }] : []),
  };
}
