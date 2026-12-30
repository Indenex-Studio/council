// Careful reading of imported values. Nothing from a file is trusted to have the right type, length or count.
import type { EvidenceState } from "../types";

/** Why a file is missing that may well be there the next time. */
export const UNREADABLE = "Couldn't be read";
/** What was left out, one line per file and reason however often it happens. */
export class Problems {
  private found = new Map<string, { path: string; reason: string; count: number; examples: string[] }>();
  /** `reason` is plain words. `example` names one case, such as an ID. */
  add(path: string, reason: string, example?: string) {
    const key = path + "\0" + reason;
    let p = this.found.get(key);
    if (!p) this.found.set(key, p = { path, reason, count: 0, examples: [] });
    p.count++;
    if (example && p.examples.length < 3) p.examples.push(example.length > 80 ? example.slice(0, 79) + "…" : example);
  }
  list(): { path: string; reason: string }[] {
    return [...this.found.values()].map(({ path, reason, count, examples }) => {
      const more = count - examples.length;
      return { path, reason: examples.length ? `${reason}: ${examples.join(", ")}${more > 0 ? ` and ${more} more` : ""}.` : reason + "." };
    });
  }
}

export type Json = Record<string, unknown>;
export const isObject = (v: unknown): v is Json => typeof v === "object" && v !== null && !Array.isArray(v);
/** Names that must never become a key of a plain object. */
export const safeKey = (k: string) => k !== "" && k.length <= 80 && k !== "__proto__" && k !== "constructor" && k !== "prototype";
/** An own property. A file can't reach what every object inherits. */
export const own = (o: Json, key: string): unknown => Object.hasOwn(o, key) ? o[key] : undefined;

export function text(v: unknown, max = 300): string | undefined {
  if (typeof v !== "string") return undefined;
  const s = v.trim();
  return s ? s.slice(0, max) : undefined;
}
export const number = (v: unknown, min = 0, max = 1e12): number | undefined =>
  typeof v === "number" && Number.isFinite(v) && v >= min && v <= max ? v : undefined;
export function list<T>(v: unknown, max: number, read: (item: unknown) => T | undefined): T[] {
  const out: T[] = [];
  if (!Array.isArray(v)) return out;
  for (const item of v) {
    if (out.length >= max) break;
    const one = read(item);
    if (one !== undefined) out.push(one);
  }
  return out;
}
export const texts = (v: unknown, max = 50, length = 300) => [...new Set(list(v, max, x => text(x, length)))];
/** Leaves out keys without a value and empty lists, so that "not stated" stays different from an empty value.
    A list that a type requires is added after this. */
export function compact<T extends object>(o: T): T {
  for (const k of Object.keys(o) as (keyof T)[]) if (o[k] === undefined || (Array.isArray(o[k]) && !(o[k] as unknown[]).length)) delete o[k];
  return o;
}

const STATES = new Map<string, EvidenceState>([
  ["proposal", "proposal"], ["proposed", "proposal"], ["implemented", "implemented"], ["playtest", "playtest"],
  ["in playtest", "playtest"], ["playtested", "playtest"], ["tested", "playtest"], ["released", "released"],
]);
/** Only explicit words count. "Merged", "done" or "approved" say nothing about the game. */
export const evidenceState = (v: unknown) => STATES.get(text(v, 40)?.toLowerCase() ?? "");

/** "dropChance", "DryingRack" or "drying_rack" as words. */
export function words(name: string): string {
  const s = name.replace(/([\p{Ll}\p{N}])(\p{Lu})/gu, (_, a: string, b: string) => a + " " + b.toLowerCase()).replace(/[-_\s]+/g, " ").trim();
  return s.charAt(0).toUpperCase() + s.slice(1);
}

/** The anchor of a heading, made the way GitHub does it, so that links written for GitHub lead to the same place. */
export const slug = (title: string) => title.trim().toLowerCase().replace(/[^\p{L}\p{M}\p{N}\p{Pc}\- ]+/gu, "").replace(/ /g, "-");
/** Anchors within one page: a repeated heading gets "-1", "-2" and so on. */
export function slugger(): (title: string) => string {
  const used = new Map<string, number>();
  return title => {
    const base = slug(title) || "section";
    let id = base, n = used.get(base) ?? 0;
    while (used.has(id)) id = `${base}-${++n}`;
    used.set(base, n);
    if (id !== base) used.set(id, 0);
    return id;
  };
}

const MONTHS = ["january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december"];
/** A date that is the whole text: 2026-12-28, 28 December 2026 or December 28, 2026. */
export function date(v: unknown): string | undefined {
  const s = text(v, 60)?.replace(/ UTC$/i, "");
  if (!s) return undefined;
  let m = /^(\d{4})-(\d\d)-(\d\d)(?:T[\d:.+\-Z]+)?$/.exec(s), y = 0, month = 0, d = 0;
  if (m) [y, month, d] = [+m[1], +m[2], +m[3]];
  else if ((m = /^(\d{1,2})\.? (\p{L}+),? (\d{4})$/u.exec(s))) [y, month, d] = [+m[3], MONTHS.indexOf(m[2].toLowerCase()) + 1, +m[1]];
  else if ((m = /^(\p{L}+) (\d{1,2}),? (\d{4})$/u.exec(s))) [y, month, d] = [+m[3], MONTHS.indexOf(m[1].toLowerCase()) + 1, +m[2]];
  const t = new Date(Date.UTC(y, month - 1, d));
  return month && y > 1900 && t.getUTCMonth() === month - 1 && t.getUTCDate() === d ? t.toISOString().slice(0, 10) : undefined;
}

/** A relative link from one file to another inside the import, or null when it leads outside. */
export function resolvePath(from: string, link: string): string | null {
  let target = link.replace(/[?#].*$/s, "");
  try { target = decodeURIComponent(target); } catch { return null; }
  if (!target || /^[a-z][a-z\d+.-]*:/i.test(target) || target.startsWith("/") || target.includes("\\")) return null;
  const parts = from.split("/").slice(0, -1);
  for (const p of target.split("/")) {
    if (p === "" || p === ".") continue;
    if (p !== "..") parts.push(p);
    else if (parts.pop() === undefined) return null;
  }
  return parts.join("/");
}
