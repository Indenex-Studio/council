// One project's open Design Studio: the current snapshot, what people wrote, and where the reader is.
import { api, onEvent } from "../api.svelte";
import { buildSnapshot } from "./adapt";
import { UNREADABLE } from "./adapt/check";
import { keepStudio, keptStudio, memoryKey } from "./enabled.svelte";
import type { DesignRecord, DesignState, Edge, Entry, EntryDataOf, EntryKind, Snapshot } from "./types";

export type Tab = "home" | "plan" | "library" | "encyclopedia" | "progression" | "economy" | "visuals" | "decisions" | "delivery" | "quests";
/** What is open. `subject` is a record, page, media or quest ID; `anchor` a heading in a page. */
export interface Place { tab: Tab; subject?: string | null; anchor?: string }

export const TABS: readonly (readonly [Tab, string])[] = [
  ["home", "Overview"], ["plan", "Plan"], ["library", "Pages"], ["encyclopedia", "Encyclopedia"], ["progression", "Progression"], ["economy", "Economy"],
  ["visuals", "Visuals"], ["quests", "Quests"], ["decisions", "Decisions"], ["delivery", "Delivery"],
];
/** How the header shows them: some directly, the others in a short menu. */
export const GROUPS: readonly { name?: string; tabs: readonly Tab[] }[] = [
  { tabs: ["home"] }, { tabs: ["plan"] },
  { name: "Game", tabs: ["library", "encyclopedia", "progression", "economy", "quests"] },
  { tabs: ["visuals"] },
  { name: "History", tabs: ["decisions", "delivery"] },
];
/** These need no imported files. */
export const FREE: readonly Tab[] = ["home", "plan"];

const emptyState: DesignState = { enabled: false, current: null, revisions: [], entries: [] };

export class Studio {
  state = $state.raw<DesignState>(emptyState);
  snapshot = $state.raw<Snapshot | null>(null);
  loading = $state(true);
  error = $state<string | null>(null);
  place = $state.raw<Place>({ tab: "home" });
  recent = $state.raw<Place[]>([]);
  /** Per-tab filters, scroll positions and the like. JSON values only. Survives reopening the project. */
  private memory: Record<string, unknown> = {};
  /** Decisions sent to the coordinator from this device. A decision itself can't be changed to say so. */
  sent = $state.raw<readonly string[]>([]);
  private run = 0;
  /** The snapshot has to be read again, even by a later load that overtakes the one that asked for it. */
  private outdated = false;
  private stop: (() => void) | undefined;

  readonly byId = $derived(new Map((this.snapshot?.records ?? []).map(r => [r.id, r])));
  readonly out = $derived(group(this.snapshot?.edges ?? [], e => e.from));
  readonly in = $derived(group(this.snapshot?.edges ?? [], e => e.to));

  constructor(readonly projectId: string) {
    const kept = keptStudio(projectId);
    if (kept) { this.state = kept.state; this.snapshot = kept.snapshot; this.loading = false; }
    try {
      const saved = JSON.parse(localStorage.getItem(memoryKey(projectId)) ?? "{}");
      this.memory = saved.memory ?? {};
      this.recent = saved.recent ?? [];
      this.sent = this.recall<string[]>("decisions.sent", []);
      if (TABS.some(([t]) => t === saved.place?.tab)) this.place = saved.place;
    } catch { /* A damaged or blocked store only loses the last position. */ }
  }

  async open() {
    // Another window or a paired device changed something.
    const run = this.run;
    const off = await onEvent<{ project_id: string }>("design-changed", p => { if (p.project_id === this.projectId) void this.load(); });
    if (run !== this.run) return off(); // Closed meanwhile.
    this.stop = off;
    await this.load();
  }
  close() {
    this.stop?.();
    this.run++;
    // What couldn't be read is tried again the next time, and so is a load that hadn't finished.
    const s = this.snapshot, whole = s && !this.outdated && s.revision === this.state.current && !s.problems.some(p => p.reason.startsWith(UNREADABLE));
    keepStudio(this.projectId, whole ? { state: this.state, snapshot: s } : null);
  }

  /** `fresh` reads the open revision again even if it is the same one, after its files were repaired. */
  async load(fresh = false) {
    const run = ++this.run;
    this.outdated ||= fresh;
    try {
      const state = await api.designGet(this.projectId);
      if (run !== this.run) return;
      if (this.outdated || state.current !== this.snapshot?.revision) {
        const next = state.current ? await buildSnapshot(this.projectId, state.current, state.revisions.find(r => r.id === state.current)?.label ?? "") : null;
        if (run !== this.run) return;
        this.snapshot = next;
        this.outdated = false;
      }
      this.state = state;
      this.error = null;
    } catch (e) {
      if (run === this.run) this.error = String(e);
    } finally {
      if (run === this.run) this.loading = false;
    }
  }

  // ---- navigation
  go(place: Place) {
    if (place.tab === this.place.tab && place.subject === this.place.subject && place.anchor === this.place.anchor) {
      if (place.anchor) this.place = { ...place }; // The same heading again: scroll to it again.
      return;
    }
    this.place = place;
    if (place.subject) this.recent = [place, ...this.recent.filter(p => p.subject !== place.subject)].slice(0, 12);
    this.persist();
  }
  /** Opens whatever an ID belongs to, on the tab made for it. */
  openId(id: string, anchor?: string) {
    const s = this.snapshot;
    const tab: Tab | null = this.byId.has(id) ? "encyclopedia" : s?.pages.some(p => p.id === id) ? "library" :
      s?.media.some(m => m.id === id) ? "visuals" : s?.quests.some(q => q.id === id) ? "quests" : null;
    if (tab) this.go({ tab, subject: id, anchor });
  }
  title(id: string): string {
    const s = this.snapshot;
    return this.byId.get(id)?.title ?? s?.pages.find(p => p.id === id)?.title ?? s?.media.find(m => m.id === id)?.title ??
      s?.quests.find(q => q.id === id)?.title ?? id;
  }
  recall<T>(key: string, fallback: T): T { return key in this.memory ? this.memory[key] as T : fallback; }
  remember(key: string, value: unknown) { this.memory[key] = $state.snapshot(value); this.persist(); }
  markSent(id: string) { this.sent = [...new Set([...this.sent, id])].slice(-2000); this.remember("decisions.sent", this.sent); }
  private persist() {
    try { localStorage.setItem(memoryKey(this.projectId), JSON.stringify({ place: this.place, recent: this.recent, memory: this.memory })); } catch { /* Private mode. */ }
  }

  // ---- what people write
  entries<K extends EntryKind>(kind: K, subject?: string | null): Entry<K>[] {
    return (this.state.entries as Entry<K>[]).filter(e => e.kind === kind && (subject === undefined || e.subject === subject));
  }
  /** Leave `id` out to add. Decisions can only be added; notes, presets and stages can be changed. */
  async save<K extends EntryKind>(kind: K, subject: string | null, data: EntryDataOf[K], id?: string, revision = this.snapshot?.revision ?? ""): Promise<Entry<K>> {
    const saved = await api.designEntrySave(this.projectId, { id: id ?? null, kind, subject, revision, data: $state.snapshot(data) as EntryDataOf[K] });
    this.state = { ...this.state, entries: [saved, ...this.state.entries.filter(e => e.id !== saved.id)] };
    return saved as Entry<K>;
  }
  async remove(id: string) {
    await api.designEntryDelete(this.projectId, id);
    this.state = { ...this.state, entries: this.state.entries.filter(e => e.id !== id) };
  }
  record(id: string | null | undefined): DesignRecord | undefined { return id ? this.byId.get(id) : undefined; }
}

function group(edges: Edge[], key: (e: Edge) => string) {
  const map = new Map<string, Edge[]>();
  for (const e of edges) {
    const list = map.get(key(e));
    if (list) list.push(e); else map.set(key(e), [e]);
  }
  return map;
}
