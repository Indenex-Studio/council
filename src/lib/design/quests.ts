// A small engine for quest graphs: walking through one, checking it and laying it out. Flags are only ever
// set, never cleared, as the files have no way to say otherwise. So every walk ends and every check is finite.
import type { QuestGraph, QuestLink, QuestNode } from "./types";

export const KINDS: Record<QuestNode["kind"], string> = {
  notice: "Notice", condition: "Condition", party: "Party", explore: "Exploration", combat: "Combat",
  search: "Search", choice: "Choice", return: "Return", reward: "Reward", end: "Ending",
};
const ENDS = new Set<QuestNode["kind"]>(["reward", "end"]);
export const flagName = (flag: string) => flag.replace(/^!/, "").replace(/[-_]+/g, " ");
/** "Needs “friend”" or "Only without “friend”". */
export const conditionText = (flag: string) => flag.startsWith("!") ? `Only without “${flagName(flag)}”` : `Needs “${flagName(flag)}”`;
const met = (flag: string, flags: ReadonlySet<string>) => flag.startsWith("!") ? !flags.has(flag.slice(1)) : flags.has(flag);

export interface Index { nodes: Map<string, QuestNode>; out: Map<string, QuestLink[]>; setBy: Map<string, string[]> }
export function index(graph: QuestGraph): Index {
  const nodes = new Map<string, QuestNode>();
  for (const n of graph.nodes) if (!nodes.has(n.id)) nodes.set(n.id, n);
  const out = new Map<string, QuestLink[]>(), setBy = new Map<string, string[]>();
  const sets = (flag: string, where: string) => setBy.set(flag, [...setBy.get(flag) ?? [], where]);
  for (const n of nodes.values()) n.sets?.forEach(f => sets(f, n.title));
  for (const l of graph.links) if (nodes.has(l.from) && nodes.has(l.to)) {
    out.set(l.from, [...out.get(l.from) ?? [], l]);
    l.sets?.forEach(f => sets(f, l.label ?? nodes.get(l.to)!.title));
  }
  return { nodes, out, setBy };
}

// ---- playing
export interface Step { node: string; /** The link taken to get here. */ link?: QuestLink; flags: string[]; gained: string[] }
export interface Choice { link: QuestLink; to: QuestNode; open: boolean; /** What is in the way, one sentence each. */ closed: string[] }

/** The first step, or null when the graph has no such step. */
export function begin(graph: QuestGraph, ix = index(graph)): Step[] | null {
  const n = ix.nodes.get(graph.start);
  return n ? [{ node: n.id, flags: [...new Set(n.sets)], gained: [...new Set(n.sets)] }] : null;
}
function enter(ix: Index, link: QuestLink, flags: ReadonlySet<string>) {
  const to = ix.nodes.get(link.to)!;
  // What a choice sets already counts when the next step asks for it.
  const withLink = new Set([...flags, ...link.sets ?? []]);
  const missing = [...(link.requires ?? []).filter(f => !met(f, flags)), ...(to.requires ?? []).filter(f => !met(f, withLink))];
  return { to, missing: [...new Set(missing)], flags: new Set([...withLink, ...to.sets ?? []]) };
}
export function choices(ix: Index, path: Step[]): Choice[] {
  const at = path.at(-1)!, flags = new Set(at.flags);
  return (ix.out.get(at.node) ?? []).map(link => {
    const { to, missing } = enter(ix, link, flags);
    return {
      link, to, open: !missing.length, closed: missing.map(f => {
        if (f.startsWith("!")) return `Closed because you already have “${flagName(f)}”.`;
        const where = [...new Set(ix.setBy.get(f) ?? [])];
        return where.length ? `Needs “${flagName(f)}”. You get it from “${where.join("” or “")}”.` : `Needs “${flagName(f)}”, and nothing in this quest gives it.`;
      }),
    };
  });
}
/** Takes a choice. A closed one changes nothing. */
export function take(ix: Index, path: Step[], link: QuestLink): Step[] {
  const at = path.at(-1)!;
  if (!(ix.out.get(at.node) ?? []).includes(link)) return path;
  const before = new Set(at.flags), next = enter(ix, link, before);
  if (next.missing.length) return path;
  return [...path, { node: link.to, link, flags: [...next.flags], gained: [...next.flags].filter(f => !before.has(f)) }];
}
export const undo = (path: Step[]) => path.length > 1 ? path.slice(0, -1) : path;
export const isEnding = (n: QuestNode) => ENDS.has(n.kind);

// ---- checking
export interface Problem { level: "problem" | "note"; text: string; nodes: string[]; /** Not everything could be checked. */ partial?: true }
const LIMIT = 20_000;

/** Problems in plain words. Every combination of flags that can really come up is walked, up to a limit. */
export function check(graph: QuestGraph, limit = LIMIT): Problem[] {
  const ix = index(graph), found: Problem[] = [];
  const problem = (text: string, nodes: string[] = []) => found.push({ level: "problem", text, nodes });
  const note = (text: string, nodes: string[] = []) => found.push({ level: "note", text, nodes });
  const name = (id: string) => `“${ix.nodes.get(id)?.title ?? id}”`;
  const names = (ids: string[]) => ids.length > 4 ? `${ids.slice(0, 4).map(name).join(", ")} and ${ids.length - 4} more` : ids.map(name).join(", ");

  const twice = [...new Set(graph.nodes.map(n => n.id).filter((id, i, a) => a.indexOf(id) !== i))];
  if (twice.length) problem(`Several steps share an ID, so only the first of each is used: ${names(twice)}.`, twice);
  for (const l of graph.links) if (!ix.nodes.has(l.from) || !ix.nodes.has(l.to))
    problem(`${l.label ? `The choice “${l.label}”` : "A link"} from ${name(l.from)} to ${name(l.to)} involves a step that doesn't exist.`, ix.nodes.has(l.from) ? [l.from] : []);

  // Conditions that can't work, whatever happens elsewhere.
  const asked = new Set<string>();
  const conditions = [
    ...[...ix.nodes.values()].map(n => ({ requires: n.requires ?? [], where: name(n.id), nodes: [n.id] })),
    ...graph.links.filter(l => ix.nodes.has(l.from) && ix.nodes.has(l.to)).map(l => ({ requires: l.requires ?? [], where: l.label ? `the choice “${l.label}”` : `the way from ${name(l.from)} to ${name(l.to)}`, nodes: [l.from] })),
  ];
  const never = new Map<string, string[]>();
  for (const c of conditions) for (const f of c.requires) {
    asked.add(f.replace(/^!/, ""));
    if (f.startsWith("!")) { if (c.requires.includes(f.slice(1))) problem(`${c.where[0].toUpperCase()}${c.where.slice(1)} needs “${flagName(f)}” and forbids it at the same time.`, c.nodes); }
    else if (!ix.setBy.has(f)) never.set(f, [...new Set([...never.get(f) ?? [], ...c.nodes])]);
  }
  for (const [f, nodes] of never) problem(`Nothing in this quest gives “${flagName(f)}”, but ${names(nodes)} ${nodes.length === 1 ? "asks" : "ask"} for it.`, nodes);

  const first = begin(graph, ix);
  if (!first) {
    problem("The quest names a first step that doesn't exist.");
    return found;
  }
  // Which steps are connected at all, conditions aside.
  const connected = new Set([graph.start]);
  for (const id of connected) for (const l of ix.out.get(id) ?? []) connected.add(l.to);

  // Every state (step and flags) that a player can get into.
  const key = (node: string, flags: Iterable<string>) => JSON.stringify([node, ...[...flags].sort()]);
  type State = { node: string; flags: Set<string>; back: number[]; stuck: boolean; end: boolean };
  const states: State[] = [{ node: graph.start, flags: new Set(first[0].flags), back: [], stuck: false, end: false }];
  const known = new Map([[key(graph.start, first[0].flags), 0]]);
  const used = new Set<QuestLink>();
  let complete = true;
  walk: for (let i = 0; i < states.length; i++) {
    const s = states[i], links = ix.out.get(s.node) ?? [];
    let ways = 0;
    for (const l of links) {
      const next = enter(ix, l, s.flags);
      if (next.missing.length) continue;
      ways++;
      used.add(l);
      const k = key(l.to, next.flags);
      let to = known.get(k);
      if (to === undefined) {
        if (states.length >= limit) { complete = false; break walk; }
        to = states.length;
        known.set(k, to);
        states.push({ node: l.to, flags: next.flags, back: [], stuck: false, end: false });
      }
      states[to].back.push(i);
    }
    s.end = isEnding(ix.nodes.get(s.node)!);
    s.stuck = !ways && !s.end;
  }
  const reached = new Set(states.map(s => s.node));

  const apart = [...ix.nodes.keys()].filter(id => !connected.has(id));
  if (apart.length) problem(`No way leads to ${names(apart)}.`, apart);
  if (!complete) found.push({ level: "note", text: "This quest has too many combinations to walk them all, so the check is not complete.", nodes: [], partial: true });
  else {
    const shut = [...connected].filter(id => !reached.has(id));
    if (shut.length) problem(`A way leads to ${names(shut)}, but its conditions can never be met.`, shut);
    for (const [from, links] of ix.out) if (reached.has(from)) for (const l of links) if (!used.has(l) && reached.has(l.to))
      problem(`${l.label ? `The choice “${l.label}”` : `The way to ${name(l.to)}`} at ${name(from)} can never be taken.`, [from]);
  }
  const ends = states.filter(s => s.end);
  if (complete && !ends.length) problem("No ending can be reached. A reward or an ending closes a quest.");
  const blank = [...reached].filter(id => !ix.out.get(id)?.length && !isEnding(ix.nodes.get(id)!));
  for (const id of blank) problem(`${name(id)} is a dead end: nothing follows, and it isn't a reward or an ending.`, [id]);
  const stuck = new Map<string, State>();
  for (const s of states) if (s.stuck && ix.out.get(s.node)?.length && !stuck.has(s.node)) stuck.set(s.node, s);
  for (const [id, s] of stuck) problem(`A player can get stuck at ${name(id)}: ${s.flags.size ? `with only ${[...s.flags].map(f => `“${flagName(f)}”`).join(", ")}` : "with nothing gathered"}, every choice is closed.`, [id]);

  // Rounds: fine while an ending can still be reached from inside.
  const canEnd = new Set<number>(), todo = states.flatMap((s, i) => s.end ? [i] : []);
  for (let i = todo.pop(); i !== undefined; i = todo.pop()) if (!canEnd.has(i)) { canEnd.add(i); todo.push(...states[i].back); }
  for (const ring of rings(ix)) {
    const inside = new Set(ring);
    const forever = complete && ends.length > 0 && states.some((s, i) => inside.has(s.node) && !canEnd.has(i)) && ![...stuck.keys(), ...blank].length;
    if (forever || (complete && !ends.length && reached.has(ring[0]))) problem(`${names(ring)} can go round forever without reaching an ending.`, ring);
    else note(`${names(ring)} can be repeated. Check that this is meant.`, ring);
  }
  const idle = [...ix.setBy.keys()].filter(f => !asked.has(f));
  if (idle.length) note(`Nothing asks for ${idle.map(f => `“${flagName(f)}”`).join(", ")} yet.`);
  return found.sort((a, b) => Number(a.level === "note") - Number(b.level === "note"));
}

/** Groups of steps that lead back to themselves (Tarjan, without recursion). */
function rings(ix: Index): string[][] {
  const order = new Map<string, number>(), low = new Map<string, number>(), open = new Set<string>(), stack: string[] = [], result: string[][] = [];
  for (const root of ix.nodes.keys()) {
    if (order.has(root)) continue;
    const work: [string, number][] = [[root, 0]];
    while (work.length) {
      const top = work.at(-1)!, [id, at] = top, links = ix.out.get(id) ?? [];
      if (!order.has(id)) { order.set(id, order.size); low.set(id, order.get(id)!); stack.push(id); open.add(id); }
      if (at < links.length) {
        top[1]++;
        const to = links[at].to;
        if (!order.has(to)) work.push([to, 0]);
        else if (open.has(to)) low.set(id, Math.min(low.get(id)!, order.get(to)!));
        continue;
      }
      work.pop();
      if (work.length) low.set(work.at(-1)![0], Math.min(low.get(work.at(-1)![0])!, low.get(id)!));
      if (low.get(id) !== order.get(id)) continue;
      const ring = stack.splice(stack.indexOf(id));
      ring.forEach(n => open.delete(n));
      if (ring.length > 1 || links.some(l => l.to === id)) result.push(ring);
    }
  }
  return result;
}

// ---- layout
/** Columns and rows for the graph: the author's own positions when every step has one, else by distance from the start. */
export function layout(graph: QuestGraph): Map<string, { column: number; row: number }> {
  const ix = index(graph), nodes = [...ix.nodes.values()], at = new Map<string, { column: number; row: number }>();
  const taken = new Set<string>();
  const put = (id: string, column: number, row: number) => {
    while (taken.has(column + "/" + row)) row++;
    taken.add(column + "/" + row);
    at.set(id, { column, row });
  };
  if (nodes.every(n => Number.isFinite(n.x) && Number.isFinite(n.y))) {
    // Positions may be pixels. Only their order matters here.
    const rank = (values: number[]) => new Map([...new Set(values)].sort((a, b) => a - b).map((v, i) => [v, i]));
    const xs = rank(nodes.map(n => n.x!)), ys = rank(nodes.map(n => n.y!));
    nodes.forEach(n => put(n.id, xs.get(n.x!)!, ys.get(n.y!)!));
    return at;
  }
  // Depth first from the start. Links back to an open step close a circle and don't move anything.
  const state = new Map<string, 1 | 2>(), sorted: string[] = [], back = new Set<QuestLink>();
  for (const root of [graph.start, ...ix.nodes.keys()]) {
    if (!ix.nodes.has(root) || state.has(root)) continue;
    const work: [string, number][] = [[root, 0]];
    state.set(root, 1);
    while (work.length) {
      const top = work.at(-1)!, link = (ix.out.get(top[0]) ?? [])[top[1]++];
      if (!link) { state.set(top[0], 2); sorted.push(top[0]); work.pop(); }
      else if (state.get(link.to) === 1) back.add(link);
      else if (!state.has(link.to)) { state.set(link.to, 1); work.push([link.to, 0]); }
    }
  }
  const column = new Map<string, number>();
  for (const id of sorted.reverse()) {
    const c = column.get(id) ?? 0;
    column.set(id, c);
    for (const l of ix.out.get(id) ?? []) if (!back.has(l)) column.set(l.to, Math.max(column.get(l.to) ?? 0, c + 1));
  }
  const place = new Map(sorted.map((id, i) => [id, i]));
  [...column].sort((a, b) => a[1] - b[1] || place.get(a[0])! - place.get(b[0])!).forEach(([id, c]) => put(id, c, 0));
  return at;
}
