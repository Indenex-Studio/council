// The way of a design from idea to players. What a person says (a stage entry) and what GitHub shows
// (Evidence) stay two things: nothing here moves a stage because of GitHub, and a merge is never a release.
import type { DeliveryLink, DesignRecord, Entry, Evidence, Media, Page, QuestGraph, Snapshot, Stage, StageData } from "./types";

export const STAGES: readonly Stage[] = ["Concept", "Design", "Development", "Playtest", "Released"];
export const STAGE_HELP: Record<Stage, string> = {
  Concept: "An idea worth keeping", Design: "Being worked out", Development: "Being built", Playtest: "Being tried by people", Released: "Players have it",
};
/** Without a touch for this long, an entry that isn't finished is worth another look. */
export const QUIET_DAYS = 60;
const DAY = 86_400_000;
const at = (s: Stage) => STAGES.indexOf(s);

// ---- links
export interface Link { kind: Evidence["kind"]; repo: string; id: string; label: string }
/** A github.com link to an issue, pull request, commit or release. Null for anything else. */
export function readLink(url: string): Link | null {
  const m = /^https:\/\/github\.com\/([\w.-]+\/[\w.-]+)\/(?:(issues|pull)\/([1-9]\d*)|commit\/([0-9a-f]{7,40})|releases\/tag\/([^?#\s]+?))(?:[/?#]\S*)?$/i.exec(url.trim());
  if (!m) return null;
  const [, repo, what, number, sha, tag] = m;
  if (number) return what.toLowerCase() === "pull" ? { kind: "pull", repo, id: number, label: `Pull request ${number}` } : { kind: "issue", repo, id: number, label: `Issue ${number}` };
  if (sha) return { kind: "commit", repo, id: sha, label: `Commit ${sha.slice(0, 7)}` };
  let name = tag;
  try { name = decodeURIComponent(tag); } catch { /* Shown as written. */ }
  return { kind: "release", repo, id: name, label: `Release ${name}` };
}
/** Why a link can't be added, in words, or null. */
export function linkProblem(url: string, repo: string | null | undefined, have: readonly string[]): string | null {
  const link = readLink(url);
  if (!link) return "Paste the address of an issue, pull request, commit or release on github.com.";
  if (repo && link.repo.toLowerCase() !== repo.toLowerCase()) return `Council reads only this project's own repository, ${repo}.`;
  if (have.some(u => u.trim().toLowerCase() === url.trim().toLowerCase())) return "This link is already here.";
  return null;
}
export interface ItemLink { url: string; note?: string; label: string; /** Added by a person in Council, so it can be taken away. */ own: boolean }

// ---- items
export interface Item {
  id: string; title: string; kind: string;
  /** Still in the open version of the files. */
  exists: boolean; record?: DesignRecord;
  entry?: Entry<"stage">; stage: Stage | null; review: boolean; blocked: string;
  links: ItemLink[];
}
export type Subject = DesignRecord | Page | QuestGraph | Media;
export function subjectsOf(s: Snapshot): Map<string, Subject> {
  return new Map<string, Subject>([...s.media, ...s.quests, ...s.pages, ...s.records].map(x => [x.id, x]));
}
const kindOf = (s: Subject | undefined) => !s ? "" : "kind" in s ? s.kind : "nodes" in s ? "quest" : "page";

/** Everything with a stage or a GitHub link, by title. `also`: one more, whether or not it has either. */
export function itemsOf(snapshot: Snapshot, entries: readonly Entry<"stage">[], subjects = subjectsOf(snapshot), also?: string | null): Item[] {
  const stages = new Map<string, Entry<"stage">>(), links = new Map<string, DeliveryLink[]>();
  for (const e of entries) if (e.subject && !((stages.get(e.subject)?.updated_at ?? -1) >= e.updated_at)) stages.set(e.subject, e);
  for (const l of snapshot.delivery) links.set(l.record, [...links.get(l.record) ?? [], l]);
  return [...new Set([...stages.keys(), ...links.keys(), ...(also ? [also] : [])])].map(id => {
    const subject = subjects.get(id), entry = stages.get(id), given = links.get(id) ?? [];
    const seen = new Set<string>();
    const all = [...given.map(l => ({ url: l.url, note: l.note, own: false })), ...(entry?.data.links ?? []).map(url => ({ url, note: undefined, own: true }))]
      .filter(l => !seen.has(l.url) && seen.add(l.url)).map(l => ({ ...l, label: readLink(l.url)?.label ?? l.url }));
    return {
      id, title: subject?.title ?? id, kind: kindOf(subject), exists: !!subject, record: subject && "source" in subject ? subject : undefined,
      entry, stage: entry && STAGES.includes(entry.data.stage) ? entry.data.stage : null, review: !!entry?.data.review, blocked: entry?.data.blocked ?? "", links: all,
    };
  }).sort((a, b) => a.title.localeCompare(b.title));
}

/** What a subject says, without where it was read from: a new commit alone changes nothing. */
export function fingerprint(s: Subject | undefined): string | null {
  if (!s) return null;
  const drop = new Set(["source", "commit", "date", "headings", "pinned", "x", "y"]);
  const plain = (v: unknown): unknown => Array.isArray(v) ? v.map(plain) : v && typeof v === "object"
    ? Object.fromEntries(Object.entries(v).filter(([k, x]) => !drop.has(k) && x !== undefined).sort(([a], [b]) => a < b ? -1 : 1).map(([k, x]) => [k, plain(x)])) : v;
  return JSON.stringify(plain(s));
}

export interface Staleness { stale: boolean; why: string }
/** `before`: the subject in the version the entry was written for. Undefined: that version isn't there (yet), so
 *  a change can't be told, and that is no reason to call the entry stale. */
export function staleness(item: Item, revision: string, now: Subject | undefined, before: { subject: Subject | undefined; label: string } | undefined, clock = Date.now()): Staleness | null {
  const e = item.entry;
  if (!e) return null;
  if (!item.exists) return { stale: true, why: "This item is no longer in the open version of the files." };
  const other = e.revision !== revision;
  if (other && before && fingerprint(before.subject) !== fingerprint(now)) {
    return { stale: true, why: before.subject ? `The files changed this item after you wrote it, in ${before.label}.` : `This item wasn't in ${before.label}, which you wrote it for.` };
  }
  const days = Math.floor((clock - e.updated_at) / DAY);
  if (days >= QUIET_DAYS && item.stage !== "Released") return { stale: true, why: `Nobody has touched this for ${days} days.` };
  if (other && !before) return { stale: false, why: "You wrote this for another version of the files. Whether the item changed since isn't known." };
  return null;
}

// ---- what GitHub shows
export interface Shown { label: string; value: string; known: boolean }
const CHECKS = { passed: "Passed", failed: "Failed", pending: "Still running", none: "None ran" } as const;
const UNKNOWN = "Not known";
export const ACCESS: Record<Evidence["access"], string> = {
  ok: "", denied: "Council has no access to this.", missing: "Not found, or no access.", offline: "GitHub can't be reached.", limited: "GitHub's request limit is used up for now.",
};
/** Nothing was ever read, so there is nothing to show but the reason. */
export const blank = (e: Evidence | undefined): boolean => !e || (e.access !== "ok" && !e.title && !e.state && !e.release);
export const reason = (e: Evidence): string => e.message || ACCESS[e.access];

const day = (iso: string) => { const d = new Date(iso); return isNaN(+d) ? iso : d.toLocaleDateString(undefined, { day: "numeric", month: "long", year: "numeric" }); };
/** One link's facts. Whatever isn't known is said to be so, never left to look like a "no". */
export function facts(e: Evidence): Shown[] {
  if (blank(e)) return [];
  const out: Shown[] = [];
  const add = (label: string, value: string | undefined | null) => out.push({ label, value: value || UNKNOWN, known: !!value });
  if (e.kind === "issue") add("Issue", e.state === "closed" ? "Closed" + (e.closedAt ? ` on ${day(e.closedAt)}` : "") : e.state && "Open");
  if (e.kind === "pull") {
    add("Pull request", e.state === "merged" ? "Merged" : e.state === "closed" ? "Closed without merging" : e.state && "Open");
    add("Latest commit", e.head?.slice(0, 7));
    add("Checks", e.checks && CHECKS[e.checks]);
    if (e.state === "merged") add("Merge commit", e.mergeCommit?.slice(0, 7));
  }
  if (e.kind === "commit") add("Commit", e.head?.slice(0, 7));
  if (e.boardStatus) add("Project board", e.boardStatus);
  if (e.kind === "commit" || e.kind === "release" || e.state === "merged") {
    add("Published build", e.release ? `${e.release.tag}, ${day(e.release.publishedAt)}${e.release.prerelease ? " (pre-release)" : ""}` : e.release === null ? e.kind === "release" ? "Not published" : "None found with this change" : undefined);
  }
  return out;
}

const build = (r: NonNullable<Evidence["release"]>) => r.prerelease ? "pre-release" : "published build";
const changes = (list: readonly Evidence[]) => list.filter(e => e.kind === "pull" || e.kind === "commit");
const named = (e: Evidence) => readLink(e.url)?.label ?? "The link";
const lower = (s: string) => s[0].toLowerCase() + s.slice(1);

/** The one line that matters most about an item's links. */
export function summary(links: readonly ItemLink[], known: ReadonlyMap<string, Evidence>): Shown {
  const label = "GitHub";
  if (!links.length) return { label, value: "No GitHub link yet", known: false };
  const all = links.flatMap(l => known.get(l.url) ?? []);
  if (!all.length) return { label, value: "Not checked yet", known: false };
  const say = (value: string, sure = true): Shown => ({ label, value, known: sure });
  if (all.every(blank)) return say(`Not known. ${reason(all[0])}`, false);
  const work = changes(all), old = all.some(e => e.access !== "ok" && !blank(e)) ? " (an earlier answer)" : "";
  const open = work.find(e => e.state === "open");
  if (open) return say(`${named(open)} is open${open.checks && open.checks !== "none" ? `, checks ${{ passed: "passed", failed: "failed", pending: "still running" }[open.checks]}` : ""}${old}`);
  const waiting = work.find(e => (e.state === "merged" || e.kind === "commit") && e.release === null);
  if (waiting) return say((waiting.state === "merged" ? "Merged, not in a published build yet" : "Not in a published build yet") + old);
  if (work.some(e => blank(e) || (e.release === undefined && e.state !== "closed"))) return say("Not known whether a published build has it", false);
  // A build linked next to a change says nothing about whether it has that change.
  const release = (work.length ? work : all).find(e => e.release)?.release;
  if (release) return say(`In ${build(release)} ${release.tag}`);
  if (work.length) return say(`${named(work[0])} was closed without merging${old}`);
  const issue = all.find(e => e.kind === "issue" && e.state);
  if (issue) return say(`${named(issue)} is ${issue.state}${old}`);
  return say("Not known", false);
}

/** Where a person's stage and GitHub don't fit together. `sure: false` means GitHub can't say. */
export interface Mismatch { text: string; sure: boolean }
export function mismatches(stage: Stage | null, links: readonly ItemLink[], known: ReadonlyMap<string, Evidence>): Mismatch[] {
  const out: Mismatch[] = [];
  const say = (text: string, sure = true) => out.push({ text, sure });
  const all = links.map(l => known.get(l.url) ?? null);
  const read = all.filter(e => e !== null);
  const work = changes(read);
  // An old answer still proves a merge and a release, which don't go away. It doesn't prove that one is missing.
  const now = (e: Evidence) => e.access === "ok";
  const open = work.filter(e => now(e) && e.state === "open");
  const merged = work.filter(e => e.state === "merged" || (e.kind === "commit" && !blank(e)));
  const unreleased = merged.filter(e => now(e) && e.release === null);
  const released = (work.length ? work : read).filter(e => e.release);
  const closed = work.filter(e => now(e) && e.state === "closed");
  const unsure = all.some(e => e === null || (e.kind !== "issue" && (blank(e) || (e.state !== "open" && e.state !== "closed" && !e.release && !(now(e) && e.release === null)))));

  if (stage === "Released") {
    if (unreleased.length) say(unreleased.length < merged.length ? "You marked this Released, but some of the linked changes aren't in a published build." : "You marked this Released, but no published build with the change was found.");
    for (const e of open) say(`You marked this Released, but ${lower(named(e))} is still open.`);
    if (!unreleased.length && !open.length) {
      if (unsure) say("You marked this Released. Whether a published build has the change isn't known.", false);
      else if (!released.length) say(closed.length ? `You marked this Released, but ${lower(named(closed[0]))} was closed without merging.` : "You marked this Released, but no change or build is linked that would show it.");
    }
  } else {
    if (unreleased.length) say(`${unreleased.some(e => e.state === "merged") ? "Merged" : "Committed"}, not in a published build yet.`);
    else if (released.length && !open.length && !unsure) say(`${released[0].release!.prerelease ? "Pre-release" : "Published build"} ${released[0].release!.tag} has the linked change${stage ? `, but you have this at ${stage}` : ""}.`);
    if (stage && at(stage) < at("Development") && merged.some(e => e.state === "merged")) say(`Work on this has been merged, but you have it at ${stage}.`);
    if (stage && at(stage) >= at("Development") && closed.length && !open.length && !merged.length) say(`${named(closed[0])} was closed without merging.`);
  }
  for (const e of read) if (now(e) && e.kind === "issue") {
    if (e.state === "closed" && stage && at(stage) < at("Playtest")) say(`${named(e)} is closed, but you have this at ${stage}.`);
    if (e.state === "open" && stage === "Released") say(`${named(e)} is still open.`);
  }
  return out;
}

// ---- small things the view needs
/** The entry's data with one change, without empty fields. */
export function change(data: StageData | undefined, part: Partial<StageData>): StageData {
  const next = { stage: "Concept" as Stage, ...data, ...part };
  return { stage: next.stage, ...(next.review && { review: true }), ...(next.blocked?.trim() && { blocked: next.blocked.trim() }), ...(next.links?.length && { links: next.links }) };
}
export function since(ms: number, clock = Date.now()): string {
  const minutes = Math.floor(Math.max(0, clock - ms) / 60_000);
  if (!minutes) return "just now";
  const [n, unit] = minutes < 60 ? [minutes, "minute"] : minutes < 1440 ? [Math.floor(minutes / 60), "hour"] : [Math.floor(minutes / 1440), "day"];
  return `${n} ${unit}${n === 1 ? "" : "s"} ago`;
}
export const chunks = <T>(list: readonly T[], size: number): T[][] => Array.from({ length: Math.ceil(list.length / size) }, (_, i) => list.slice(i * size, (i + 1) * size));
