// JSON files: explicit records with their links, process tables, ranks, and the catalog of a package.
// What a file states and what only two equal names suggest stay apart (Edge.basis).
import type { Basis, DecisionData, DeliveryLink, DesignRecord, Edge, Fact, Ingredient, Media, QuestGraph, QuestLink, QuestNode, RankRow, Rel, SourceRef, Verdict } from "../types";
import { compact, date, evidenceState, isObject, list, number, own, safeKey, slug, text, texts, words, type Json, type Problems } from "./check";
import { isEconomy, type Economy } from "./economy";

const RELS = new Set<string>(["drops", "inputTo", "makes", "refinesTo", "hasEffect", "usedBy", "canBeUsedIn", "requires", "teaches", "locatedIn", "relatedTo"] satisfies Rel[]);
const BASES = new Set<string>(["source", "name", "forecast", "hypothesis"] satisfies Basis[]);
const VERDICTS = new Map<string, Verdict>([["approve", "approve"], ["approved", "approve"], ["revise", "revise"], ["reject", "reject"], ["rejected", "reject"], ["defer", "defer"], ["deferred", "defer"]]);
const SCOPES = new Set(["concept", "design", "in-game"]);
const ROLES = new Set(["concept", "model", "animation", "screenshot", "gameplay"]);
const NODES = new Set(["notice", "condition", "party", "explore", "combat", "search", "choice", "return", "reward", "end"]);
/** Kinds that aren't things, so a material of the same name can't mean them. */
const NOT_THINGS = new Set(["process", "recipe", "profession", "quest", "place", "dungeon", "system", "monster", "effect"]);
export const MAX_RECORDS = 50_000, MAX_EDGES = 250_000;
const NAME_NOTE = "Matched by display name only. The source gives no ID that proves it is the same thing.";
const UNPROVEN = ["Item ID", "Weight", "Drop source", "Grade", "Effects"];

const idOf = (v: unknown) => typeof v === "number" && Number.isFinite(v) ? String(v) : text(v, 200);
const basisOf = (v: unknown): Basis | undefined => typeof v === "string" && BASES.has(v) ? v as Basis : undefined;
const strings = (v: unknown) => list(v, 5000, idOf);

/** Where one file's statements come from. */
export interface Origin { path: string; revision: string; commit?: string }
interface MediaClaim { id?: string; path: string; from: string; title?: string; role?: Media["role"]; origin?: string; sha256?: string; records: string[]; compareWith?: string }
interface Named { name: string; process: string; origin: Origin; rel: "inputTo" | "makes"; count: number }

export interface Catalog { path: string; project?: string; date?: string; commits: Record<string, string> }
/** The list of files that a package brings along, or null when the JSON is something else. */
export function readCatalog(path: string, data: unknown): Catalog | null {
  if (!isObject(data) || !Array.isArray(own(data, "files")) || Array.isArray(own(data, "records")) || !(isObject(own(data, "sources")) || text(own(data, "snapshot")))) return null;
  const commits: Record<string, string> = {};
  const sources = own(data, "sources");
  if (isObject(sources)) for (const [k, v] of Object.entries(sources).slice(0, 50)) if (safeKey(k) && typeof v === "string" && /^[0-9a-f]{7,64}$/i.test(v)) commits[k] = v;
  return { path, project: text(own(data, "project"), 120), date: date(own(data, "snapshot")) ?? date(own(data, "date")), commits };
}
/** The project and revision that a records file states about itself. */
export const statedProject = (data: unknown) => isObject(data) && Array.isArray(own(data, "records")) ? text(own(data, "project"), 120) : undefined;

export class Records {
  readonly records = new Map<string, DesignRecord>();
  readonly edges: Edge[] = [];
  readonly decisions: DecisionData[] = [];
  readonly delivery: DeliveryLink[] = [];
  readonly quests: QuestGraph[] = [];
  ranks: RankRow[] = [];
  readonly media: MediaClaim[] = [];
  private keys = new Map<string, Edge>();
  private named: Named[] = [];
  private statements: { record: string; fact: Fact }[] = [];
  /** Which file a decision or a delivery link came from, to name it in a problem. */
  private from = new Map<DecisionData | DeliveryLink, string>();

  constructor(private problems: Problems, private economy: Economy) {}

  /** Takes every part it knows out of one parsed file. */
  read(origin: Origin, data: unknown) {
    const { path } = origin, add = (reason: string, example?: string) => this.problems.add(path, reason, example);
    if (Array.isArray(data)) {
      if (isObject(data[0]) && isEconomy(Object.keys(data[0]))) return this.economy.json(path, data);
      return add("Council doesn't recognise what is in this file");
    }
    if (!isObject(data)) return add("Council doesn't recognise what is in this file");
    const part = (key: string) => { const v = own(data, key); return Array.isArray(v) ? v : null; };
    const schema = own(data, "schema");
    const table = ["p", "processes"].map(part).find(t => t?.some(p => isObject(p) && Array.isArray(own(p, "needs")) && "result" in p));
    const rows = part("rows"), first = rows?.find(isObject), ranks = part("ranks");
    const own1 = ["records", "edges", "decisions", "delivery", "quests", "media"].filter(part);
    const isRows = !!first && isEconomy(Object.keys(first));
    const study = own(data, "economy"), isStudy = isObject(study);
    if (!table && !isRows && !ranks && !own1.length && !isStudy) return add("Council doesn't recognise what is in this file");
    if (schema !== undefined && schema !== 1) return add("Made for another version of Council's format, so nothing of it was read");
    const stated = text(own(data, "revision"), 120);
    const from = stated ? { ...origin, revision: stated } : origin;
    for (const r of part("records") ?? []) this.record(from, r);
    for (const e of part("edges") ?? []) this.edge(from, e);
    for (const d of part("decisions") ?? []) this.decision(from, d);
    for (const d of part("delivery") ?? []) this.deliver(from, d);
    for (const q of part("quests") ?? []) this.quest(from, q);
    for (const m of part("media") ?? []) this.claim(from, m);
    if (table) for (const p of table) this.process(from, p);
    if (ranks) this.rankRows(path, ranks);
    if (isStudy) this.economy.describe(study);
    if (rows && isRows) { this.economy.describe(data); this.economy.json(path, rows); }
  }

  private put(path: string, r: DesignRecord): boolean {
    if (this.records.has(r.id)) { this.problems.add(path, "IDs that are used twice. The first record was kept", r.id); return false; }
    if (this.records.size >= MAX_RECORDS) { this.problems.add(path, `Only the first ${MAX_RECORDS} records are kept`); return false; }
    this.records.set(r.id, r);
    return true;
  }
  private source(origin: Origin, anchor?: string, v?: unknown): SourceRef {
    const s = isObject(v) ? v : {};
    return compact<SourceRef>({ path: text(own(s, "path"), 500) ?? origin.path, anchor: text(own(s, "anchor"), 200) ?? anchor, revision: text(own(s, "revision"), 120) ?? origin.revision, commit: text(own(s, "commit"), 64) ?? origin.commit });
  }

  private record(origin: Origin, v: unknown) {
    const { path } = origin;
    const id = isObject(v) ? idOf(own(v, "id")) : undefined, title = isObject(v) ? text(own(v, "title")) ?? text(own(v, "name")) : undefined;
    if (!isObject(v) || !id || !title) return this.problems.add(path, "Records without an ID or a title were left out", id ?? title);
    const kind = text(own(v, "kind"), 60);
    if (!kind) this.problems.add(path, "Records that don't say what kind they are", id);
    const state = evidenceState(own(v, "state"));
    if (!state && own(v, "state") != null) this.problems.add(path, "States that Council doesn't know were left out", `${id} (${String(own(v, "state")).slice(0, 40)})`);
    const source = this.source(origin, id, own(v, "source"));
    const missing = texts(own(v, "missing"));
    const facts = list<Fact>(own(v, "facts"), 60, f => {
      const label = isObject(f) ? text(own(f, "label"), 80) : undefined, value = isObject(f) ? scalar(own(f, "value")) : undefined;
      return isObject(f) && label && value !== undefined ? { label, value, basis: basisOf(own(f, "basis")) ?? "source", source: isObject(own(f, "source")) ? this.source(origin, id, own(f, "source")) : source } : undefined;
    });
    // A richer file may state more than the fields Council knows, such as a weight. Those become facts, and an
    // explicit null is a gap that the author knows about.
    for (const [k, x] of Object.entries(v)) {
      if (FIELDS.has(k) || !safeKey(k) || facts.length >= 60) continue;
      const value = scalar(x);
      if (x === null) { if (missing.length < 50 && !missing.includes(words(k))) missing.push(words(k)); }
      else if (value !== undefined) facts.push({ label: words(k), value, basis: "source", source });
      else this.problems.add(path, "Fields that Council can't read were left out", `${id}.${k}`);
    }
    const s = (key: string, max = 120) => text(own(v, key), max);
    this.put(path, compact<DesignRecord>({
      id, kind: kind?.toLowerCase() ?? "other", title, summary: s("summary", 20_000) ?? s("description", 20_000), state,
      profession: s("profession"), location: s("location"), owner: s("owner"), rarity: s("rarity", 60), rank: number(own(v, "rank"), 0, 10_000),
      station: s("station"), tool: s("tool"), minigame: s("minigame"), yield: number(own(v, "yield")),
      needs: this.needs(path, id, own(v, "needs")), tags: texts(own(v, "tags"), 50, 60), facts, missing, media: texts(own(v, "media"), 50, 500), source,
    }));
  }
  /** Objects, or [name, count, quality weight]. */
  private needs(path: string, id: string, v: unknown): Ingredient[] {
    return list<Ingredient>(v, 60, n => {
      const [name, count, weight, record] = Array.isArray(n) ? n : isObject(n) ? [own(n, "name") ?? own(n, "record"), own(n, "count"), own(n, "qualityWeight"), own(n, "record")] : [];
      const title = text(name), amount = number(count);
      if (!title || amount === undefined) return void this.problems.add(path, "Ingredients without a name or an amount were left out", id);
      return compact<Ingredient>({ name: title, record: idOf(record), count: amount, qualityWeight: number(weight) });
    });
  }

  private edge(origin: Origin, v: unknown) {
    const [from, rel, to] = Array.isArray(v) ? v : isObject(v) ? [own(v, "from"), own(v, "rel"), own(v, "to")] : [];
    const a = idOf(from), b = idOf(to);
    if (!a || !b || typeof rel !== "string" || !RELS.has(rel)) return this.problems.add(origin.path, "Links that Council can't read were left out", `${a ?? "?"} ${String(rel).slice(0, 40)} ${b ?? "?"}`);
    const o = isObject(v) ? v : {};
    const chance = scalar(own(o, "chance") ?? own(o, "dropChance"));
    const note = [text(own(o, "note"), 1000), chance && "Chance: " + chance].filter(Boolean).join(" · ") || undefined;
    this.link({ from: a, rel: rel as Rel, to: b, count: number(own(o, "count")), basis: basisOf(own(o, "basis")) ?? "source", note, source: this.source(origin, undefined, own(o, "source")) }, true);
  }
  /** Adds a link once. `stated` reports a second one that says something else. */
  link(e: Edge, stated = false) {
    const key = JSON.stringify([e.from, e.rel, e.to]), known = this.keys.get(key), path = e.source?.path ?? "";
    if (known) {
      if (stated && (known.count !== e.count || known.note !== e.note || known.basis !== e.basis)) this.problems.add(path, "Links that are stated twice in different ways. The first was kept", `${e.from} ${e.rel} ${e.to}`);
      return;
    }
    if (this.edges.length >= MAX_EDGES) return this.problems.add(path, `Only the first ${MAX_EDGES} links are kept`);
    this.keys.set(key, compact(e));
    this.edges.push(e);
  }

  private decision(origin: Origin, v: unknown) {
    if (!isObject(v)) return this.problems.add(origin.path, "Decisions that Council can't read were left out");
    const id = idOf(own(v, "id")), record = idOf(own(v, "record"));
    const verdict = VERDICTS.get((text(own(v, "verdict"), 40) ?? text(own(v, "state"), 40) ?? "").toLowerCase()), scope = text(own(v, "scope"), 40);
    if (!verdict || !scope || !SCOPES.has(scope)) return this.problems.add(origin.path, "Decisions without a clear verdict or scope were left out", id ?? record);
    if (id && this.decisions.some(d => d.id === id)) return this.problems.add(origin.path, "IDs that are used twice. The first decision was kept", id);
    if (this.decisions.length >= 5000) return this.problems.add(origin.path, "Only the first 5000 decisions are kept");
    const m = own(v, "media"), mid = isObject(m) ? text(own(m, "id"), 500) : undefined, sha = isObject(m) ? text(own(m, "sha256"), 64) : undefined;
    const s = (key: string, max = 10_000) => text(own(v, key), max);
    const d = compact<DecisionData>({
      id, record, verdict, scope: scope as DecisionData["scope"], reason: s("reason") ?? s("note") ?? "", alternatives: s("alternatives"), tradeoffs: s("tradeoffs"),
      thread: s("thread", 1000), supersedes: idOf(own(v, "supersedes")), by: s("by", 120), revision: s("revision", 120) ?? origin.revision, media: mid && sha ? { id: mid, sha256: sha } : undefined,
    });
    this.decisions.push(d);
    this.from.set(d, origin.path);
  }

  private deliver(origin: Origin, v: unknown) {
    const record = isObject(v) ? idOf(own(v, "record")) : undefined;
    if (!isObject(v) || !record) return this.problems.add(origin.path, "Delivery entries without a record were left out");
    const merged = own(v, "merged"), released = own(v, "released");
    // Merged is not released. Without a stated release, say exactly that.
    const release = typeof released === "string" ? text(released, 120) : undefined;
    const says = [merged === true ? "Merged" : merged === false ? "Not merged" : "", release ? `Release: ${release}` : released === true ? "Released" : merged !== undefined || "released" in v ? "No release stated" : ""].filter(Boolean).join(". ");
    if (says) this.statements.push({ record, fact: { label: "Delivery", value: says, basis: "source", source: this.source(origin) } });
    const raw = text(own(v, "url"), 500);
    if (!raw) { if (!says) this.problems.add(origin.path, "Delivery entries that state nothing were left out", record); return; }
    const url = githubUrl(raw);
    if (!url) return this.problems.add(origin.path, "Only https links to github.com can show the state of the work. Others were left out", record);
    if (this.delivery.length >= 10_000 || this.delivery.some(d => d.record === record && d.url === url)) return;
    const d = compact<DeliveryLink>({ record, url, note: [text(own(v, "note"), 1000), says].filter(Boolean).join(" · ") || undefined });
    this.delivery.push(d);
    this.from.set(d, origin.path);
  }

  private quest(origin: Origin, v: unknown) {
    const id = isObject(v) ? idOf(own(v, "id")) : undefined, title = isObject(v) ? text(own(v, "title")) : undefined, bad = (why: string) => this.problems.add(origin.path, why, id);
    if (!isObject(v) || !id || !title) return bad("Quests without an ID or a title were left out");
    if (this.quests.some(q => q.id === id)) return bad("IDs that are used twice. The first quest was kept");
    if (this.quests.length >= 1000) return bad("Only the first 1000 quests are kept");
    const ids = new Set<string>();
    const nodes = list<QuestNode>(own(v, "nodes"), 1000, n => {
      const nid = isObject(n) ? idOf(own(n, "id")) : undefined, name = isObject(n) ? text(own(n, "title")) : undefined, kind = isObject(n) ? own(n, "kind") : undefined;
      if (!isObject(n) || !nid || !name || typeof kind !== "string" || !NODES.has(kind) || ids.has(nid)) return void bad("Quest steps that are unclear or used twice were left out");
      ids.add(nid);
      return compact<QuestNode>({ id: nid, kind: kind as QuestNode["kind"], title: name, text: text(own(n, "text"), 20_000), requires: texts(own(n, "requires")), sets: texts(own(n, "sets")), records: texts(own(n, "records")), x: number(own(n, "x"), -1e6, 1e6), y: number(own(n, "y"), -1e6, 1e6) });
    });
    const links = list<QuestLink>(own(v, "links"), 5000, l => {
      const from = isObject(l) ? idOf(own(l, "from")) : undefined, to = isObject(l) ? idOf(own(l, "to")) : undefined;
      if (!isObject(l) || !from || !to || !ids.has(from) || !ids.has(to)) return void bad("Quest paths to a step that doesn't exist were left out");
      return compact<QuestLink>({ from, to, label: text(own(l, "label")), requires: texts(own(l, "requires")), sets: texts(own(l, "sets")) });
    });
    const start = idOf(own(v, "start"));
    if (!start || !ids.has(start)) return bad("Quests without a first step were left out");
    const state = evidenceState(own(v, "state"));
    this.quests.push({ nodes, links, ...compact<Omit<QuestGraph, "nodes" | "links">>({ id, title, summary: text(own(v, "summary"), 20_000), state, basis: basisOf(own(v, "basis")) ?? (state === "proposal" ? "hypothesis" : "source"), start }) });
  }

  private claim(origin: Origin, v: unknown) {
    const path = isObject(v) ? text(own(v, "path"), 500) : undefined;
    if (!isObject(v) || !path) return this.problems.add(origin.path, "Pictures without a path were left out");
    const r = own(v, "role");
    this.media.push({ from: origin.path, path, id: idOf(own(v, "id")), title: text(own(v, "title")), role: typeof r === "string" && ROLES.has(r) ? r as Media["role"] : undefined, origin: text(own(v, "origin"), 1000), sha256: text(own(v, "sha256"), 64)?.toLowerCase(), records: strings(own(v, "records")), compareWith: text(own(v, "compareWith"), 500) });
  }

  private rankRows(path: string, rows: unknown[]) {
    const seen = new Set<number>();
    const out = list<RankRow>(rows.slice(0, 2000).map((r, i) => [r, i]), 2000, x => {
      const [r, i] = x as [unknown, number];
      const n = (key: string, max?: number) => isObject(r) ? number(own(r, key), 0, max) : undefined;
      const rank = isObject(r) && own(r, "rank") !== undefined ? n("rank", 10_000) : i;
      const [cap, time, fatigue, steps, bowls, batch] = [n("cap", 100), n("time"), n("fatigue"), n("steps"), n("bowls"), n("batch")];
      const title = isObject(r) ? text(own(r, "title"), 80) : undefined;
      if (rank === undefined || seen.has(rank) || cap === undefined || time === undefined || fatigue === undefined || steps === undefined || bowls === undefined || batch === undefined) return void this.problems.add(path, "Ranks with missing or impossible values were left out", "rank " + (rank ?? i));
      seen.add(rank);
      return { rank, title: title ?? "", cap, time, fatigue, steps, bowls, batch };
    });
    if (!this.ranks.length) this.ranks = out.sort((a, b) => a.rank - b.rank);
    else if (JSON.stringify(out) !== JSON.stringify(this.ranks)) this.problems.add(path, "A second table of ranks was left out, because it differs from the first");
  }

  private process(origin: Origin, v: unknown) {
    const id = isObject(v) ? idOf(own(v, "id")) : undefined, title = isObject(v) ? text(own(v, "name")) ?? text(own(v, "title")) : undefined;
    if (!isObject(v) || !id || !title) return this.problems.add(origin.path, "Processes without an ID or a name were left out", id ?? title);
    const source = this.source(origin, id), result = text(own(v, "result")), qty = number(own(v, "qty"));
    // "None" stays: the source says that no tool is needed, which is more than not knowing.
    const said = (key: string) => { const s = text(own(v, key), 120); return s && words(s); };
    const needs = this.needs(origin.path, id, own(v, "needs"));
    const facts: Fact[] = result ? [{ label: "Result", value: result, basis: "source", source }] : [];
    for (const [k, x] of Object.entries(v)) if (!PROCESS_FIELDS.has(k) && safeKey(k) && facts.length < 60) {
      const value = scalar(x);
      // A flag that is off says nothing worth reading on every process.
      if (value !== undefined && x !== false) facts.push({ label: words(k), value, basis: "source", source });
    }
    const state = evidenceState(own(v, "state"));
    if (!this.put(origin.path, compact<DesignRecord>({
      id, kind: "process", title, state, profession: text(own(v, "skill"), 120), rank: number(own(v, "rank"), 0, 10_000), minigame: said("game"), tool: said("tool"), station: said("station"),
      yield: qty, needs, facts, missing: [result ? "Proof that the result is an item. It may be an action or a change of state" : "Result"], source,
    }))) return;
    for (const n of needs) this.named.push({ name: n.name, process: id, origin, rel: "inputTo", count: n.count });
    if (result) this.named.push({ name: result, process: id, origin, rel: "makes", count: qty ?? 0 });
  }

  /** Runs after every file was read: names become records, and links to nowhere are dropped. */
  finish(known: ReadonlySet<string>) {
    const things = new Map<string, DesignRecord[]>(), professions = new Map<string, string>();
    const key = (s: string) => s.toLowerCase().replace(/\s+/g, " ");
    for (const r of this.records.values()) {
      if (r.kind === "profession") { if (!professions.has(key(r.title))) professions.set(key(r.title), r.id); }
      else if (!NOT_THINGS.has(r.kind)) things.set(key(r.title), [...things.get(key(r.title)) ?? [], r]);
    }
    const used = new Set<string>(), made = new Set<string>();
    for (const n of this.named) (n.rel === "makes" ? made : used).add(key(n.name));
    const free = (prefix: string, name: string) => {
      const base = prefix + (slug(name) || encodeURIComponent(name));
      let id = base;
      for (let i = 2; this.records.has(id) || known.has(id); i++) id = `${base}-${i}`;
      return id;
    };
    const ids = new Map<string, string>();
    const thing = (name: string, origin: Origin): string | undefined => {
      const k = key(name), before = ids.get(k);
      if (before) return before;
      // A record that states its own ID is better than a second one with the same name. Two of them prove nothing.
      const stated = things.get(k);
      const id = stated?.length === 1 ? stated[0].id : free("name:", name);
      if (stated?.length !== 1 && !this.put(origin.path, { id, kind: !made.has(k) ? "material" : used.has(k) ? "component" : "item", title: name, missing: made.has(k) ? ["Proof that this is an item", ...UNPROVEN] : [...UNPROVEN], source: this.source(origin) })) return undefined;
      ids.set(k, id);
      return id;
    };
    for (const n of this.named) {
      const id = thing(n.name, n.origin);
      if (!id) continue;
      const process = this.records.get(n.process)!;
      for (const need of n.rel === "inputTo" ? process.needs ?? [] : []) if (need.name === n.name && !need.record) need.record = id;
      this.link({ from: n.rel === "inputTo" ? id : n.process, rel: n.rel, to: n.rel === "inputTo" ? n.process : id, count: n.count || undefined, basis: "name", note: NAME_NOTE, source: process.source });
    }
    for (const r of [...this.records.values()]) {
      if (r.kind !== "process") for (const n of r.needs ?? []) {
        if (n.record && this.records.has(n.record)) this.link({ from: n.record, rel: "inputTo", to: r.id, count: n.count, basis: "source", source: r.source });
        else if (n.record) { this.problems.add(r.source.path, "Ingredients whose record isn't in the files keep only their name", `${r.id} (${n.record})`); delete n.record; }
        else {
          const match = things.get(key(n.name));
          if (match?.length === 1) { n.record = match[0].id; this.link({ from: match[0].id, rel: "inputTo", to: r.id, count: n.count, basis: "name", note: NAME_NOTE, source: r.source }); }
        }
      }
      if (!r.profession || r.kind === "profession") continue;
      let p = professions.get(key(r.profession));
      if (!p) {
        p = free("profession:", r.profession);
        if (!this.put(r.source.path, { id: p, kind: "profession", title: r.profession, source: { ...r.source, anchor: undefined } })) continue;
        professions.set(key(r.profession), p);
      }
      if (r.kind === "process" || r.kind === "recipe") this.link({ from: p, rel: "teaches", to: r.id, basis: "source", source: r.source });
    }
    for (const { record, fact } of this.statements) {
      const r = this.records.get(record);
      if (r) r.facts = [...r.facts ?? [], fact];
    }
    let kept = 0;
    for (const e of this.edges) {
      const end = [e.from, e.to].find(id => !this.records.has(id) && !known.has(id) && !this.quests.some(q => q.id === id));
      if (end === undefined) this.edges[kept++] = e;
      else this.problems.add(e.source?.path ?? "", "Links to something that isn't in the files were left out", `${e.from} ${e.rel} ${e.to}`);
    }
    this.edges.length = kept;
    const exists = (id?: string) => !!id && (this.records.has(id) || known.has(id) || this.quests.some(q => q.id === id));
    // A decision stays readable when its record was removed. It is history.
    for (const d of this.decisions) if (d.record && !exists(d.record)) this.problems.add(this.from.get(d)!, "Decisions about records that aren't in the files. They are kept", d.record);
    const gone = (path: string, record: string) => this.problems.add(path, "Delivery entries for records that aren't in the files were left out", record);
    for (const { record, fact } of this.statements) if (!exists(record)) gone(fact.source!.path, record);
    let left = 0;
    for (const d of this.delivery) if (exists(d.record)) this.delivery[left++] = d; else if (!this.statements.some(s => s.record === d.record)) gone(this.from.get(d)!, d.record);
    this.delivery.length = left;
  }
}

const FIELDS = new Set(["id", "kind", "title", "name", "summary", "description", "state", "profession", "location", "owner", "rarity", "rank", "station", "tool", "minigame", "yield", "needs", "tags", "facts", "missing", "media", "source"]);
const PROCESS_FIELDS = new Set(["id", "name", "title", "skill", "rank", "game", "tool", "station", "needs", "result", "qty", "state"]);

function scalar(v: unknown): string | undefined {
  if (typeof v === "number") return Number.isFinite(v) ? String(v) : undefined;
  if (typeof v === "boolean") return v ? "Yes" : "No";
  return text(v, 2000);
}
function githubUrl(raw: string): string | undefined {
  try {
    const u = new URL(raw);
    return u.protocol === "https:" && u.hostname === "github.com" && !u.username && !u.password && !u.port ? u.href : undefined;
  } catch { return undefined; }
}
