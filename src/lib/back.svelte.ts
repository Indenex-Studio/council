// The header's Back button: the pages that were open before this one, in this window, until it closes.
// App calls `record` whenever the open page changes. The Design Studio also reports where the reader is in it, so that
// one step back closes a card or returns to the previous page of the studio. It takes those steps itself when it is open.
import { chat } from "./chat.svelte";
import type { Place } from "./design/studio.svelte";
import { onForget, onMove } from "./historyCache";
import { projects } from "./projects.svelte";
import { app, type View } from "./state.svelte";

/** What is open in the Plan: a card, a part of the design tree, a design doc. */
export interface PlanSpot {
  view: string; card: string | null; part: string | null; doc: string | null;
  /** What is open, in words. For the assistant beside the page. */
  name?: string;
}
interface Spot {
  view: View;
  /** The chat that Ask shows. Null is a new one. */
  chat?: { id: string | null; project: string | null };
  /** Missing until the studio, and then its Plan, has loaded. */
  place?: Place;
  plan?: PlanSpot;
}
const MAX = 50;

// Settings drops its section once it has scrolled there, so that is no page of its own.
const pageOf = (v: View) => v.kind === "settings" ? v.kind : JSON.stringify(Object.entries(v).filter(([, x]) => x !== undefined).sort());
const placeOf = (p: Place) => JSON.stringify([p.tab, p.subject ?? null, p.anchor ?? null]);
const planOf = (p: PlanSpot) => JSON.stringify([p.view, p.card, p.part, p.doc]);
/** The same page, as far as both sides know. What still loads is no other page. */
function same(a: Spot, b: Spot): boolean {
  return pageOf(a.view) === pageOf(b.view) &&
    // A new chat gets its ID with the first message.
    (!a.chat?.id || a.chat.id === b.chat?.id) &&
    (!a.place || !b.place || placeOf(a.place) === placeOf(b.place)) &&
    (!a.plan || !b.plan || planOf(a.plan) === planOf(b.plan));
}
/** The reader closed what they had open, which is a step back by hand. */
function closed(from: Spot, to: Spot): boolean {
  if (pageOf(from.view) !== pageOf(to.view) || !from.place || from.place.tab !== to.place?.tab) return false;
  if (from.place.subject) return !to.place.subject;
  const a = from.plan, b = to.plan;
  return !!a && !!b && a.view === b.view && ((!!a.card && !b.card) || (!!a.part && !b.part) || (!!a.doc && !b.doc));
}

class Trail {
  private steps = $state.raw<Spot[]>([]);
  private here: Spot | null = null;
  private goneChats = new Set<string>();
  /** The project that a chat was linked to last, or null for none. */
  private linked = new Map<string, string | null>();
  /** Reported by the open studio and its Plan. */
  studio = $state.raw<{ projectId: string; place: Place } | null>(null);
  plan = $state.raw<{ projectId: string; spot: PlanSpot } | null>(null);
  /** Where the studio and its Plan go next. Each takes its own, so that it counts once. */
  toPlace = $state.raw<{ projectId: string; place: Place } | null>(null);
  toPlan = $state.raw<{ projectId: string; spot: PlanSpot } | null>(null);

  readonly can = $derived(this.steps.some(s => this.exists(s)));

  constructor() {
    onForget(removal => {
      if (!removal) { this.steps = []; this.here = null; }
      else if (removal.kind === "chat") { this.goneChats.add(removal.id); this.steps = [...this.steps]; }
    });
    onMove((id, projectId) => {
      if (this.linked.get(id) === projectId) return;
      this.linked.set(id, projectId);
      this.steps = [...this.steps];
    });
  }

  /** Reads everything it depends on, so an effect that calls it runs again on every change. */
  record() {
    const view = app.view, inDesign = view.kind === "project" && view.section === "design" ? view.id : null;
    const now: Spot = { view };
    void chat.view;
    if (view.kind === "ask") now.chat = chat.opened;
    if (inDesign && this.studio?.projectId === inDesign) now.place = this.studio.place;
    if (now.place?.tab === "plan" && this.plan?.projectId === inDesign) now.plan = this.plan.spot;
    this.moved(now);
  }
  private moved(now: Spot) {
    const from = this.here;
    if (from && same(from, now)) { this.here = { ...from, ...now }; return; }
    this.here = now;
    if (!from) return;
    this.toPlace = this.toPlan = null;
    const last = this.steps.at(-1);
    this.steps = last && closed(from, now) && same(last, now) ? this.steps.slice(0, -1) : [...this.steps.slice(1 - MAX), from];
  }

  /** The Plan was read. Steps to something in it that is gone now are dropped, so that none leads nowhere. */
  keep(projectId: string, has: (kind: "card" | "part" | "doc", id: string) => boolean) {
    const left = (p: PlanSpot): PlanSpot => ({ view: p.view, card: p.card && has("card", p.card) ? p.card : null,
      part: p.part && has("part", p.part) ? p.part : null, doc: p.doc && has("doc", p.doc) ? p.doc : null });
    const dead = (s: Spot | null) => !!s?.plan && s.view.kind === "project" && s.view.id === projectId && planOf(left(s.plan)) !== planOf(s.plan);
    const wasDead = dead(this.here);
    // The page that is open stays, without what is gone.
    if (wasDead) this.here = { ...this.here!, plan: left(this.here!.plan!) };
    if (this.toPlan?.projectId === projectId) this.toPlan = { projectId, spot: left(this.toPlan.spot) };
    if (!wasDead && !this.steps.some(dead)) return;
    const steps = this.steps.filter(s => !dead(s));
    // Two steps in a row that are the same now count once, and the page that is open is no step.
    this.steps = steps.filter((s, i) => { const next = steps[i + 1] ?? this.here; return !next || !same(s, next); });
  }

  /** A project, worker or chat that was deleted or moved meanwhile is passed over. */
  private exists({ view, chat }: Spot): boolean {
    if (chat?.id && (this.goneChats.has(chat.id) || (this.linked.has(chat.id) && this.linked.get(chat.id) !== chat.project))) return false;
    const id = view.kind === "project" ? view.id : view.kind === "thread" ? view.projectId : null;
    if (id && !projects.list.some(p => p.id === id)) return false;
    const list = view.kind === "thread" ? projects.threads[view.projectId] : view.kind === "project" && view.section === "group" ? projects.groupChats[view.id] : undefined;
    return !list || list.some(x => x.id === (view.kind === "thread" ? view.id : view.kind === "project" ? view.chat : ""));
  }

  async back() {
    // A view with unfinished work may ask first, as for the quick switcher.
    const from = this.here, may = !app.mayLeave || app.mayLeave();
    if (may !== true && !await may) return;
    if (this.here !== from) return; // Something else was opened during the question.
    let i = this.steps.length - 1;
    while (i >= 0 && !this.exists(this.steps[i])) i--;
    if (i < 0) return;
    const to = this.steps[i];
    this.steps = this.steps.slice(0, i);
    this.here = to;
    const projectId = to.view.kind === "project" ? to.view.id : "";
    this.toPlace = to.place ? { projectId, place: to.place } : null;
    this.toPlan = to.plan ? { projectId, spot: to.plan } : null;
    if (pageOf(app.view) !== pageOf(to.view)) app.view = to.view;
    if (to.chat && (to.chat.id !== chat.opened.id || to.chat.project !== chat.opened.project)) void chat.open(to.chat.id, to.chat.project);
  }
}
export const trail = new Trail();
