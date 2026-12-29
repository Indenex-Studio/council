// What the encyclopedia shows: a searchable index, the relations of one record, and comparisons.
import { isProven, makersOf, needsOf, productsOf, rawMaterials, words, type World } from "./trace";
import type { Basis, DesignRecord, Edge, EvidenceState, Rel } from "./types";

const NOT_ITEMS = new Set(["monster", "recipe", "effect", "profession", "quest", "dungeon", "place", "system"]);
/** Something a player can hold. Unknown kinds count as items, as games name their own. */
export const isItem = (r: DesignRecord) => !NOT_ITEMS.has(r.kind);
export const STATES: Record<EvidenceState, string> = { proposal: "Proposal", implemented: "In the code", playtest: "In playtest", released: "Released" };
export const capital = (s: string) => s.charAt(0).toUpperCase() + s.slice(1);
export const plural = (n: number, one: string, many = one + "s") => `${n.toLocaleString("en")} ${n === 1 ? one : many}`;

// ---- index ------------------------------------------------------------------------------------------------
export interface Row { record: DesignRecord; text: string; title: string; /** What is unknown: stated by the files, then found by Council. */ missing: string[] }
export interface Filters { text: string; kind: string; profession: string; station: string; tool: string; minigame: string; state: string; from: number | null; to: number | null; missing: "" | "with" | "without"; gap: string; pictured: boolean; sort: "title" | "kind" | "rank" | "missing" }
export const NO_FILTERS: Filters = { text: "", kind: "", profession: "", station: "", tool: "", minigame: "", state: "", from: null, to: null, missing: "", gap: "", pictured: false, sort: "title" };
/** As a state filter: records whose state no source gives. */
export const UNSTATED = "unstated";

/** What the links should say and don't. Kept apart from what the files themselves list as missing. */
export function gaps(world: World, r: DesignRecord): string[] {
  const has = (map: World["in"], ...rels: Rel[]) => (map.get(r.id) ?? []).some(e => rels.includes(e.rel));
  const list: string[] = [];
  if (r.kind === "recipe") {
    const needs = needsOf(world, r.id);
    if (!needs) list.push("Its ingredients");
    else if (needs.some(n => !n.record || !world.byId.has(n.record))) list.push("A page for each ingredient");
    if (!has(world.out, "makes")) list.push("What it makes");
    if (r.yield === undefined && !productsOf(world, r.id).some(e => e.count)) list.push("How many one run makes");
    if (r.rank === undefined) list.push("The rank it needs");
  } else if (isItem(r)) {
    if (!has(world.in, "drops", "makes", "refinesTo") && !has(world.out, "locatedIn") && !r.location) list.push("Where it comes from");
    if (!has(world.out, "inputTo", "refinesTo", "usedBy", "canBeUsedIn", "hasEffect")) list.push("What it is used for");
  }
  return list;
}

export function buildIndex(world: World, records: readonly DesignRecord[]): Row[] {
  return records.map(record => ({
    record, title: record.title.toLocaleLowerCase(), missing: [...record.missing ?? [], ...gaps(world, record)],
    text: [record.title, record.id, record.kind, record.summary, record.profession, record.location, record.owner, record.rarity, record.station, record.tool, record.minigame, ...record.tags ?? [], ...record.missing ?? [], ...(record.needs ?? []).map(n => n.name), ...(record.facts ?? []).flatMap(f => [f.label, f.value])].join("\n").toLocaleLowerCase(),
  }));
}

export function search(rows: readonly Row[], f: Filters): Row[] {
  const terms = f.text.toLocaleLowerCase().split(/\s+/).filter(Boolean);
  const same = (want: string, is: string | undefined) => !want || want === is;
  const hits = rows.filter(({ record: r, text, missing }) =>
    same(f.kind, r.kind) && same(f.profession, r.profession) && same(f.station, r.station) && same(f.tool, r.tool) && same(f.minigame, r.minigame) &&
    same(f.state, r.state ?? UNSTATED) && (f.from === null || (r.rank !== undefined && r.rank >= f.from)) && (f.to === null || (r.rank !== undefined && r.rank <= f.to)) &&
    (!f.missing || (f.missing === "with") === missing.length > 0) && (!f.gap || missing.includes(f.gap)) && (!f.pictured || !!r.media?.length) && terms.every(t => text.includes(t)));
  // A title that starts with, then contains, what was typed comes before a mention elsewhere.
  const near = (r: Row) => !terms.length ? 0 : r.title.startsWith(terms[0]) ? 0 : terms.every(t => r.title.includes(t)) ? 1 : terms.some(t => r.title.includes(t)) ? 2 : 3;
  const byTitle = (a: Row, b: Row) => a.title < b.title ? -1 : a.title > b.title ? 1 : 0;
  const by: Record<Filters["sort"], (a: Row, b: Row) => number> = {
    title: (a, b) => near(a) - near(b), kind: (a, b) => a.record.kind.localeCompare(b.record.kind),
    rank: (a, b) => (a.record.rank ?? 1e9) - (b.record.rank ?? 1e9), missing: (a, b) => b.missing.length - a.missing.length,
  };
  return hits.sort((a, b) => by[f.sort](a, b) || byTitle(a, b));
}

export type Facet = "kind" | "profession" | "station" | "tool" | "minigame" | "state";
/** The values that occur, with how often. */
export function facet(rows: readonly Row[], key: Facet): [string, number][] {
  const count = new Map<string, number>();
  for (const { record } of rows) {
    const value = record[key] ?? (key === "state" ? UNSTATED : undefined);
    if (value) count.set(value, (count.get(value) ?? 0) + 1);
  }
  return [...count].sort((a, b) => a[0].localeCompare(b[0]));
}
export function missingGroups(rows: readonly Row[]): [string, number][] {
  const count = new Map<string, number>();
  for (const row of rows) for (const m of new Set(row.missing)) count.set(m, (count.get(m) ?? 0) + 1);
  return [...count].sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]));
}

/** Which rows of a long list to draw. `top` is where the list starts, measured from the top of the window. */
export function windowOf(total: number, columns: number, height: number, top: number, view: number, spare = 6) {
  const rows = Math.ceil(total / columns);
  const first = Math.min(Math.max(0, Math.floor(-top / height) - spare), Math.max(0, rows - 1));
  const last = Math.min(rows, Math.max(first + 1, Math.ceil((view - top) / height) + spare));
  return { start: first * columns, end: Math.min(total, last * columns), offset: first * height, size: rows * height };
}

// ---- one record -------------------------------------------------------------------------------------------
export interface Related { id: string; title: string; kind: string; state?: EvidenceState; basis: Basis; note?: string; count?: number; words: string }
export interface Group { title: string; items: Related[] }
export interface Section { key: string; title: string; intro?: string; groups: Group[]; empty?: string }

/** How often something drops, in the words of the link or else of the item. */
export function dropGroup(e: Edge, item?: DesignRecord): "Rare drops" | "Common drops" | "Drops, how often isn't stated" {
  const read = (s?: string) => !s ? null : /\b(rare|epic|legendary|mythic|unique)\b/i.test(s) ? "Rare drops" as const : /\b(un)?common\b|\balways\b/i.test(s) ? "Common drops" as const : null;
  return read(e.note) ?? read(item?.rarity) ?? "Drops, how often isn't stated";
}

/** The relations of a record, facts first. Proposals and name matches always sit in groups of their own. */
export function sections(world: World, r: DesignRecord): Section[] {
  const out = world.out.get(r.id) ?? [], into = world.in.get(r.id) ?? [];
  const other = (e: Edge) => e.from === r.id ? e.to : e.from;
  // The open record's own state is in its heading. Here it matters whether the link and its other end are certain.
  const sure = (e: Edge) => e.basis === "source" && world.byId.get(other(e))?.state !== "proposal";
  const list = (edges: Edge[]): Related[] => edges.map(e => {
    const o = world.byId.get(other(e));
    const outgoing = e.from === r.id, against = e.rel === "teaches" || e.rel === "requires" || e.rel === "locatedIn";
    return { id: other(e), title: o?.title ?? other(e), kind: o?.kind ?? "", state: o?.state, basis: e.basis, note: e.note, count: e.count, words: words(e.rel, outgoing !== against ? "down" : "up") };
  }).sort((a, b) => a.title.localeCompare(b.title));
  const group = (title: string, edges: Edge[]): Group[] => edges.length ? [{ title, items: list(edges) }] : [];
  const drops = (edges: Edge[], item: (e: Edge) => DesignRecord | undefined) => (["Rare drops", "Common drops", "Drops, how often isn't stated"] as const).flatMap(g => group(g, edges.filter(e => dropGroup(e, item(e)) === g)));
  const rel = (edges: Edge[], ...rels: Rel[]) => edges.filter(e => rels.includes(e.rel));
  // Pages and pictures aren't records. That one mentions an item says nothing about its use.
  const mention = (e: Edge) => e.rel === "relatedTo" && !world.byId.has(other(e));
  const found: Section[] = [];
  const add = (key: string, title: string, groups: Group[], empty?: string, intro?: string) => { if (groups.length || empty) found.push({ key, title, groups, empty, intro }); };

  if (isItem(r)) {
    const from = rel(into, "drops", "makes", "refinesTo"), facts = from.filter(sure);
    add("obtained", "Obtained from", [...drops(rel(facts, "drops"), () => r), ...group("Made by", rel(facts, "makes")), ...group("Refined from", rel(facts, "refinesTo")), ...group("Proposed or not confirmed", from.filter(e => !sure(e)))],
      facts.length ? undefined : r.location ? `The files name a place, ${r.location}, but no drop or recipe that is in the game.` : "The files name no drop or recipe that is in the game.");
    const to = rel(out, "inputTo", "refinesTo", "usedBy"), used = to.filter(sure);
    // A recipe that lists this name is a use, although the name alone doesn't prove which item it means.
    const named = rel(to, "inputTo").filter(e => e.basis === "name" && world.byId.get(other(e))?.state !== "proposal");
    add("used", "Used in", [...group("Recipes", rel(used, "inputTo")), ...group("Refines to", rel(used, "refinesTo")), ...group("People and professions", rel(used, "usedBy")), ...group("Listed by name, item not confirmed", named)],
      used.length || named.length ? undefined : "The files name no recipe in the game that uses it.");
    const maybe = [...to.filter(e => !sure(e) && !named.includes(e)), ...rel(out, "canBeUsedIn").filter(e => !sure(e)), ...[...rel(out, "relatedTo"), ...rel(into, "relatedTo")].filter(e => !mention(e))];
    add("possible", "Other possible uses", [...group("Proposed", maybe.filter(e => e.basis !== "name" && e.rel !== "relatedTo")), ...group("Not confirmed", maybe.filter(e => e.basis === "name" || e.rel === "relatedTo"))], undefined, "Ideas and name matches, not facts about the game.");
  } else {
    if (r.kind === "monster") add("drops", "Drops", drops(rel(out, "drops"), e => world.byId.get(e.to)), "The files name nothing that it drops.");
    add("related", "May be related", group("Not confirmed", [...rel(out, "relatedTo"), ...rel(into, "relatedTo")].filter(e => !mention(e))));
  }
  add("mentions", "Pages about it", group("", [...into, ...out].filter(mention)));
  add("effects", "Effects", group("", rel(out, "hasEffect")));
  add("bearers", "Found on", group("", rel(into, "hasEffect")));
  add("quests", "Quests and dungeons", group("", rel(out, "canBeUsedIn").filter(e => sure(e) || !isItem(r))));
  add("useful", "Useful here", group("", rel(into, "canBeUsedIn")));
  add("teaches", "What it teaches", group("", rel(out, "teaches")));
  add("users", "What it uses", group("", rel(into, "usedBy")));
  if (r.kind !== "recipe") add("taught", "Taught by", group("", rel(into, "teaches")));
  add("requires", "Requires", group("", rel(out, "requires")));
  add("needed", "Needed for", group("", rel(into, "requires")));
  add("places", "Found in", group("", rel(out, "locatedIn")));
  add("lives", "What is here", group("", rel(into, "locatedIn")));
  return found;
}

// ---- compare ----------------------------------------------------------------------------------------------
export interface Cell { text: string; known: boolean }
export interface CompareRow { label: string; part: "About" | "Ingredients" | "Links" | "Facts"; cells: Cell[]; verdict: "same" | "different" | "unknown"; note?: string }
const UNKNOWN: Cell = { text: "Not known", known: false };
const cell = (value: string | number | undefined | null): Cell => value === undefined || value === null || value === "" ? UNKNOWN : { text: String(value), known: true };

export function compare(world: World, ids: readonly string[]): CompareRow[] {
  const all = ids.flatMap(id => world.byId.get(id) ?? []);
  const rows: CompareRow[] = [];
  const add = (part: CompareRow["part"], label: string, cells: Cell[], keep = true, note?: string) => {
    if (!keep && cells.every(c => !c.known)) return;
    const same = cells.every(c => c.text.toLocaleLowerCase() === cells[0].text.toLocaleLowerCase());
    rows.push({ part, label, cells, verdict: cells.some(c => !c.known) ? "unknown" : same ? "same" : "different", note });
  };
  const names = (edges: Edge[], end: "from" | "to") => cell(edges.map(e => (world.byId.get(e[end])?.title ?? e[end]) + (isProven(world, e) || e.basis === "source" ? "" : e.basis === "name" ? " (name match)" : " (proposed)")).sort().join(", "));
  const out = (r: DesignRecord, rel: Rel) => (world.out.get(r.id) ?? []).filter(e => e.rel === rel);
  const into = (r: DesignRecord, ...rels: Rel[]) => (world.in.get(r.id) ?? []).filter(e => rels.includes(e.rel));
  const recipes = all.some(r => r.kind === "recipe");

  if (all.some(r => r.kind !== all[0].kind)) add("About", "Kind", all.map(r => cell(capital(r.kind))));
  if (recipes) add("About", "Makes", all.map(r => names(out(r, "makes"), "to")));
  add("About", "State", all.map(r => cell(r.state && STATES[r.state])));
  add("About", "Profession", all.map(r => cell(r.profession)), recipes);
  const [a, b] = all.map(r => r.rank);
  add("About", "Rank", all.map(r => cell(r.rank)), recipes, all.length === 2 && a !== undefined && b !== undefined && a !== b ? `${Math.abs(a - b)} ${a < b ? "ranks lower" : "ranks higher"}` : undefined);
  add("About", "Station", all.map(r => cell(r.station)), recipes);
  add("About", "Tool", all.map(r => cell(r.tool)), recipes);
  add("About", "Minigame", all.map(r => cell(r.minigame)), recipes);
  if (recipes) add("About", "One run makes", all.map(r => cell(productsOf(world, r.id)[0]?.count ?? r.yield)));
  add("About", "Rarity", all.map(r => cell(r.rarity)), false);
  add("About", "Place", all.map(r => cell(r.location)), false);

  if (recipes) {
    const lists = all.map(r => needsOf(world, r.id));
    // A record is the same thing whatever a recipe calls it. Without one, only the exact name counts.
    const key = (n: { record?: string; name: string }) => n.record ?? "name:" + n.name.toLocaleLowerCase();
    const label = new Map<string, string>();
    for (const n of lists.flatMap(l => l ?? [])) if (!label.has(key(n))) label.set(key(n), (n.record && world.byId.get(n.record)?.title) || n.name);
    const users = (k: string) => lists.filter(l => l?.some(n => key(n) === k)).length;
    for (const k of [...label.keys()].sort((x, y) => users(y) - users(x))) {
      add("Ingredients", label.get(k)!, lists.map(l => {
        if (!l) return UNKNOWN;
        const uses = l.filter(n => key(n) === k);
        if (!uses.length) return { text: "Not used", known: true };
        if (uses.some(n => n.count === null)) return { text: "Amount not known", known: false };
        const weights = [...new Set(uses.map(n => n.qualityWeight ?? "not known"))];
        return { text: `${uses.reduce((s, n) => s + n.count!, 0)}, quality weight ${weights.join(" and ")}`, known: true };
      }));
    }
    if (!label.size) add("Ingredients", "Ingredients", lists.map(l => l ? { text: "None", known: true } : UNKNOWN));
  }
  const thing = (r: DesignRecord) => r.kind === "recipe" ? productsOf(world, r.id).flatMap(e => world.byId.get(e.to) ?? []) : [r];
  if (all.some(isItem)) {
    add("Links", "Obtained from", all.map(r => names(into(r, "drops", "makes", "refinesTo"), "from")));
    add("Links", "Used in", all.map(r => names(out(r, "inputTo"), "to")), false);
  }
  add("Links", recipes ? "Effects of the result" : "Effects", all.map(r => names(thing(r).flatMap(t => out(t, "hasEffect")), "to")), recipes);
  add("Links", "Quests and dungeons", all.map(r => names(thing(r).flatMap(t => out(t, "canBeUsedIn")), "to")), false);

  const facts = all.map(r => [...r.facts ?? [], ...r.kind === "recipe" ? thing(r).flatMap(t => t.facts ?? []) : []]);
  for (const label of new Set(facts.flat().map(f => f.label))) add("Facts", label, facts.map(l => {
    const f = l.find(x => x.label === label);
    return f ? { text: f.value + (f.basis === "forecast" ? " (forecast)" : f.basis === "source" ? "" : f.basis === "name" ? " (name match)" : " (proposed)"), known: true } : UNKNOWN;
  }));
  return rows;
}

export interface Counterpart { id: string; score: number; why: string }
/** Records worth comparing with, best first: the same kind of result, the same craft or shared ingredients. */
export function counterparts(world: World, id: string, limit = 6): Counterpart[] {
  const r = world.byId.get(id);
  if (!r) return [];
  const kindsOf = (x: DesignRecord) => new Set(productsOf(world, x.id).flatMap(e => world.byId.get(e.to)?.kind ?? []));
  const needs = (x: DesignRecord) => new Set((needsOf(world, x.id) ?? []).map(n => n.record ?? n.name));
  const kinds = kindsOf(r), mine = needs(r), found: Counterpart[] = [];
  for (const o of world.byId.values()) {
    if (o.id === id || o.kind !== r.kind) continue;
    let score = 0;
    const why: string[] = [];
    if (r.kind === "recipe") {
      const kind = [...kindsOf(o)].find(k => kinds.has(k));
      if (kind) { score += 3; why.push(`also makes ${/^[aeiou]/.test(kind) ? "an" : "a"} ${kind}`); }
      const shared = [...needs(o)].filter(n => mine.has(n));
      if (shared.length) { score += 2 * shared.length; why.push("shares " + shared.slice(0, 2).map(n => world.byId.get(n)?.title ?? n).join(" and ") + (shared.length > 2 ? ` and ${shared.length - 2} more` : "")); }
    } else { score += 1; why.push(`also ${/^[aeiou]/.test(o.kind) ? "an" : "a"} ${o.kind}`); }
    if (r.profession && r.profession === o.profession) { score += 2; why.push(`also ${o.profession}`); }
    if (r.location && r.location === o.location) { score += 1; why.push(`also in ${o.location}`); }
    if (!score) continue;
    // A proposal is best held against something that exists.
    score += o.state === "released" || o.state === "implemented" ? 4 : o.state === "playtest" ? 1 : 0;
    if (r.station && r.station === o.station) score += 0.5;
    if (r.rank !== undefined && o.rank !== undefined) score -= Math.min(1, Math.abs(r.rank - o.rank) / 50);
    found.push({ id: o.id, score, why: capital(why.join(", ")) });
  }
  return found.sort((a, b) => b.score - a.score || a.id.localeCompare(b.id)).slice(0, limit);
}

export interface Support { label: string; id?: string; status: "yes" | "unsure" | "no"; why: string }
/** Whether the game already has what a recipe needs, by what the files say: every ingredient all the way down, the
 *  station, the tool and the minigame. "No" means no source says so, which isn't proof that the game lacks it. */
export function support(world: World, recipe: string): Support[] {
  const r = world.byId.get(recipe);
  if (!r) return [];
  const live = (s?: EvidenceState) => s === "implemented" || s === "released";
  const list: Support[] = [], plan = rawMaterials(world, recipe), needs = needsOf(world, recipe);
  if (!needs) list.push({ label: "Ingredients", status: "no", why: "The files don't state them." });
  const wanted = new Set([...(needs ?? []).flatMap(n => n.record ?? []), ...plan.steps.map(s => s.item), ...plan.raw.flatMap(x => x.record ?? [])]);
  wanted.delete(plan.item);
  for (const id of wanted) {
    const item = world.byId.get(id);
    if (!item) { list.push({ label: (needs ?? []).find(n => n.record === id)?.name ?? id, status: "no", why: "The files have no page for it." }); continue; }
    const drops = (world.in.get(id) ?? []).filter(e => e.rel === "drops" && world.byId.has(e.from)), makers = makersOf(world, id);
    const state = (e: Edge) => world.byId.get(e.from)!.state;
    const drop = drops.find(e => e.basis === "source" && live(state(e))), maker = makers.find(e => e.basis === "source" && live(state(e)));
    const name = (e: Edge) => world.byId.get(e.from)!.title;
    const others = [...makers, ...drops], maybe = others.find(e => e.basis === "source" && state(e) !== "proposal") ?? others.find(e => state(e) !== "proposal") ?? others[0];
    const maybeState = maybe && state(maybe);
    list.push({ label: item.title, id, ...(
      maker ? { status: "yes", why: `Made by ${name(maker)}.` } :
      drop ? { status: "yes", why: `Dropped by ${name(drop)}.` } :
      maybe && maybe.basis !== "source" && maybeState !== "proposal" ? { status: "unsure", why: `${name(maybe)} may supply it, but the link isn't confirmed.` } :
      maybeState === "playtest" ? { status: "unsure", why: `${name(maybe!)} is still in playtest.` } :
      maybe && !maybeState ? { status: "unsure", why: `The files don't say whether ${name(maybe)} is in the game.` } :
      item.location ? { status: "unsure", why: `The files place it in ${item.location}, but name no recipe or drop.` } :
      { status: "no", why: maybe ? `Only a proposal supplies it: ${name(maybe)}.` : "No recipe or drop in the files supplies it." }) as Pick<Support, "status" | "why"> });
  }
  for (const x of plan.raw) if (!x.record) list.push({ label: x.name, status: "no", why: "The files have no page for it." });
  for (const [key, label] of [["station", "Station"], ["tool", "Tool"], ["minigame", "Minigame"]] as const) {
    const value = r[key];
    if (!value || /^none$/i.test(value)) continue;
    const users = [...world.byId.values()].filter(o => o.kind === "recipe" && o.id !== recipe && o[key] === value && live(o.state));
    list.push({ label: `${label}: ${value}`, status: users.length ? "yes" : "no", why: users.length ? `${users[0].title}${users.length > 1 ? ` and ${plural(users.length - 1, "other recipe")}` : ""} already ${users.length > 1 ? "use" : "uses"} it.` : "No built recipe uses it, as far as the files say." });
  }
  const order = { no: 0, unsure: 1, yes: 2 };
  return list.sort((a, b) => order[a.status] - order[b.status]);
}
