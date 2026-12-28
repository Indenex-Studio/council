// Turns the stored files of one revision into a Snapshot. Pure apart from reading the files. Files are recognised
// by what is in them, never by the project's name. The format is described in docs/design-studio.md.
import { api, inTauri } from "../api.svelte";
import type { DesignRecord, Media, Page, Snapshot, StoredFile } from "./types";
import { Problems, resolvePath } from "./adapt/check";
import { Economy } from "./adapt/economy";
import { mediaStem, mediaSubject, toMedia } from "./adapt/media";
import { guidesOf, linksOf, Mentions, toPage } from "./adapt/markdown";
import { readCatalog, Records, statedProject, type Catalog } from "./adapt/records";

export { slug, slugger } from "./adapt/check";
export { headings } from "./adapt/markdown";

const BATCH_FILES = 40, BATCH_BYTES = 2_000_000;
/** Links from one page to the records it names. More would be a list, not a hint. */
const MENTIONS_PER_PAGE = 60;

export async function buildSnapshot(projectId: string, revision: string, label: string): Promise<Snapshot> {
  const files = await api.designFiles(projectId, revision);
  // The browser preview has no files. Production builds drop this branch and the sample with it.
  if (import.meta.env.DEV && !inTauri && !files.length) {
    const { sample } = await import("./sample");
    return { ...sample, revision, label };
  }
  const problems = new Problems();
  const texts = await readTexts(projectId, revision, files.filter(f => f.kind === "json" || f.kind === "csv" || f.kind === "markdown"), problems);
  return assemble(files, texts, revision, label, problems);
}

/** One unreadable file must not take the others along. When nothing at all can be read, the import itself is gone. */
async function readTexts(projectId: string, revision: string, files: StoredFile[], problems: Problems) {
  const out = new Map<string, string>();
  let failure: unknown;
  for (let i = 0; i < files.length;) {
    const batch: StoredFile[] = [];
    for (let bytes = 0; i < files.length && batch.length < BATCH_FILES && (!batch.length || bytes + files[i].bytes <= BATCH_BYTES); i++) { batch.push(files[i]); bytes += files[i].bytes; }
    try {
      const texts = await api.designTexts(projectId, revision, batch.map(f => f.path));
      batch.forEach((f, n) => { if (typeof texts[n] === "string") out.set(f.path, texts[n]); else problems.add(f.path, "Couldn't be read"); });
    } catch {
      for (const f of batch) {
        try { out.set(f.path, (await api.designTexts(projectId, revision, [f.path]))[0] ?? ""); }
        catch (e) { failure = e; problems.add(f.path, "Couldn't be read"); }
      }
    }
  }
  if (failure !== undefined && !out.size) throw failure;
  return out;
}

const same = (a: string, b: string) => a.trim().toLowerCase() === b.trim().toLowerCase();

/** The pure part: files and their texts in, snapshot out. The order of `stored` doesn't matter. */
export function assemble(stored: StoredFile[], texts: ReadonlyMap<string, string>, revision: string, label: string, problems = new Problems()): Snapshot {
  const files = [...stored].sort((a, b) => a.path < b.path ? -1 : a.path > b.path ? 1 : 0);
  const pages: Page[] = [], parsed: [path: string, data: unknown][] = [], tables: string[] = [];
  const catalogs: Catalog[] = [];
  for (const f of files) {
    const source = texts.get(f.path);
    if (source === undefined) continue;
    if (f.kind === "markdown") pages.push(toPage(f.path, source));
    else if (f.kind === "csv") tables.push(f.path);
    else if (f.kind === "json") {
      let data: unknown;
      try { data = JSON.parse(source.replace(/^\uFEFF/, "")); } catch { problems.add(f.path, "This isn't valid JSON"); continue; }
      const catalog = readCatalog(f.path, data);
      if (catalog) catalogs.push(catalog); else parsed.push([f.path, data]);
    }
  }
  // The catalog closest to the top describes the package.
  const depth = (p: string) => p.split("/").length;
  const catalog = catalogs.sort((a, b) => depth(a.path) - depth(b.path))[0];
  for (const c of catalogs.slice(1)) problems.add(c.path, "Only the catalog closest to the top of the folder is used");
  const commits = catalog?.commits ?? {}, single = Object.values(commits);
  // With several sources, the files don't say which one they came from.
  const commit = single.length === 1 ? single[0] : undefined;
  const project = catalog?.project ?? parsed.map(([, d]) => statedProject(d)).find(Boolean);

  const economy = new Economy(problems), all = new Records(problems, economy);
  for (const [path, data] of parsed) {
    const other = statedProject(data);
    // Such as an example that a package brings along. It must not mix with the real game.
    if (other && project && !same(other, project)) problems.add(path, `These records belong to the project “${other}”, not to “${project}”, so they were left out`);
    else all.read({ path, revision: label || revision, commit }, data);
  }
  for (const path of tables) economy.csv(path, texts.get(path)!);

  const { media, resolve } = joinMedia(files, all, problems);
  const known = new Set([...pages.map(p => p.id), ...media.map(m => m.id)]);
  all.finish(known);
  const records = [...all.records.values()];
  linkMedia(media, records, all, resolve, problems);
  linkPages(pages, media, records, all, label || revision);

  return {
    schema: 1, project: project ?? label, revision, label, ...(catalog?.date ? { date: catalog.date } : {}), commits,
    records, edges: all.edges, pages, media, ranks: all.ranks, quests: all.quests, delivery: all.delivery,
    ...(economy.rows.length ? { economy: { rows: economy.rows, ...economy.study } } : {}), decisions: all.decisions, problems: problems.list(),
  };
}

/** Pictures with what records files say about them. `resolve` finds one by ID or path. */
function joinMedia(files: StoredFile[], all: Records, problems: Problems) {
  const media = toMedia(files), byPath = new Map(media.map(m => [m.path, m])), byId = new Map(byPath);
  for (const c of all.media) {
    const m = byPath.get(resolvePath(c.from, c.path) ?? "") ?? byPath.get(c.path);
    if (!m) { problems.add(c.from, "Pictures that aren't in the import", c.path); continue; }
    if (c.sha256 && c.sha256 !== m.sha256.toLowerCase()) { problems.add(c.from, "Pictures that changed since they were described. The description was left out", c.path); continue; }
    if (c.id && c.id !== m.id) {
      if (byId.has(c.id) || all.records.has(c.id)) problems.add(c.from, "IDs that are used twice. The picture keeps its path as ID", c.id);
      else { m.id = c.id; byId.set(c.id, m); }
    }
    if (c.title) m.title = c.title;
    if (c.role) m.role = c.role;
    if (c.origin) m.origin = c.origin;
    if (c.records.length) m.records = [...new Set([...m.records ?? [], ...c.records])];
    if (c.compareWith) m.compareWith = c.compareWith;
  }
  const resolve = (ref: string, from: string) => byId.get(ref) ?? byPath.get(resolvePath(from, ref) ?? "");
  for (const m of media) if (m.compareWith) {
    const claim = all.media.find(c => c.compareWith === m.compareWith);
    const other = resolve(m.compareWith, claim?.from ?? "");
    if (other && other !== m) m.compareWith = other.id;
    else { delete m.compareWith; problems.add(claim?.from ?? m.path, "Pictures to compare with that aren't in the import", m.path); }
  }
  for (const d of all.decisions) if (d.media) { const m = byId.get(d.media.id); if (m) d.media.id = m.id; }
  return { media, resolve };
}

function linkMedia(media: Media[], records: DesignRecord[], all: Records, resolve: (ref: string, from: string) => Media | undefined, problems: Problems) {
  const lists = new Map<Media, Set<string>>(media.map(m => [m, new Set<string>()]));
  for (const m of media) for (const id of m.records ?? []) {
    const r = all.records.get(id);
    if (!r) { problems.add(m.path, "Records that a picture names but that aren't in the files", id); continue; }
    lists.get(m)!.add(id);
    if (!r.media?.some(x => resolve(x, r.source.path) === m)) r.media = [...r.media ?? [], m.id];
  }
  const titles = new Map<string, DesignRecord[]>();
  for (const r of records) {
    if (r.media) {
      const found = new Set<string>();
      for (const ref of r.media) {
        const m = resolve(ref, r.source.path);
        if (m) { found.add(m.id); lists.get(m)!.add(r.id); }
        else problems.add(r.source.path, "Pictures that aren't in the import", `${r.id} (${ref})`);
      }
      if (found.size) r.media = [...found]; else delete r.media;
    }
    const key = r.title.toLowerCase().replace(/[-_\s]+/g, " ");
    titles.set(key, [...titles.get(key) ?? [], r]);
  }
  for (const m of media) {
    const ids = lists.get(m)!;
    // The file name equals a title. That is a hint, so the picture lists the record but the record doesn't claim it.
    for (const r of titles.get(mediaSubject(m.path))?.slice(0, 4) ?? []) if (!ids.has(r.id)) {
      ids.add(r.id);
      all.link({ from: m.id, rel: "relatedTo", to: r.id, basis: "name", note: "The file name of the picture is the same. Not confirmed." });
    }
    if (ids.size) m.records = [...ids]; else delete m.records;
  }
}

function linkPages(pages: Page[], media: Media[], records: DesignRecord[], all: Records, revision: string) {
  const byPath = new Map(media.map(m => [m.path, m.id])), byStem = new Map(media.map(m => [m.path.replace(/[^/]*$/, "") + mediaStem(m.path).toLowerCase(), m]));
  const known = new Set([...pages.map(p => p.path), ...byPath.keys()]), guides = guidesOf(pages), mentions = new Mentions(records);
  for (const p of pages) {
    const source = { path: p.path, revision };
    for (const path of linksOf(p, known, guides)) all.link({ from: p.id, rel: "relatedTo", to: byPath.get(path) ?? path, basis: "source", note: `Linked from “${p.title}”`, source });
    // A page beside the pictures often has a section for each, named like the file.
    for (const h of p.headings) {
      const m = byStem.get(p.path.replace(/[^/]*$/, "") + h.title.toLowerCase());
      if (m) all.link({ from: p.id, rel: "relatedTo", to: m.id, basis: "name", note: `“${p.title}” has a section with the name of this file`, source: { ...source, anchor: h.id } });
    }
    // One source and one note for all links of a page keep thousands of them small.
    const note = `Mentioned in “${p.title}”`;
    for (const [id] of mentions.in(p.markdown, MENTIONS_PER_PAGE)) all.link({ from: p.id, rel: "relatedTo", to: id, basis: "name", note, source });
  }
}
