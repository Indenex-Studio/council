// The features of the project that is open, for the rail and the bar above a conversation.
import { api, onEvent, type ProjectDelivery } from "./api.svelte";
import { chat } from "./chat.svelte";
import type { Plan } from "./design/plan";
import { designEnabled } from "./design/enabled.svelte";
import { openPlan } from "./design/openPlan.svelte";
import { featuresOf, type Feature, type Place } from "./features";
import { projects, workerStatus } from "./projects.svelte";
import { isReviewer } from "./reviewers";
import { app } from "./state.svelte";

/** Many workers often change at once. */
const SOON_MS = 400;

class Features {
  projectId = $state<string | null>(null);
  plan = $state.raw<Plan | null>(null);
  delivery = $state.raw<ProjectDelivery | null>(null);
  private run = 0;
  private timer: ReturnType<typeof setTimeout> | undefined;
  private listening = false;

  readonly list = $derived.by(() => this.projectId === null ? [] : featuresOf({
    threads: projects.listed(this.projectId).filter(t => t.kind === "worker"), reviewOf: projects.reviewOf, isReview: isReviewer,
    plan: this.plan, deliverables: this.delivery?.deliverables ?? [], paused: !!this.delivery?.paused,
    decisions: projects.openDecisions.filter(d => d.project_id === this.projectId), now: Date.now(),
  }));

  /** Shows this project, and reads again soon when it is shown already. */
  show(projectId: string | null) {
    if (!this.listening) {
      this.listening = true;
      void onEvent<{ project_id: string }>("plan-changed", p => { if (p.project_id === this.projectId) this.show(p.project_id); });
    }
    clearTimeout(this.timer);
    if (projectId !== this.projectId) {
      this.run++;
      this.projectId = projectId;
      this.plan = this.delivery = null;
      if (projectId) void this.load(projectId);
    } else if (projectId) this.timer = setTimeout(() => void this.load(projectId), SOON_MS);
  }
  private async load(id: string) {
    const run = ++this.run;
    const board = projects.list.find(p => p.id === id)?.board;
    // What couldn't be read stays as it was. The threads are shown either way.
    const [plan, delivery] = await Promise.all([board ? api.designPlan(id).catch(() => this.plan) : null, api.projectDelivery(id).catch(() => this.delivery)]);
    if (run !== this.run) return;
    this.plan = plan;
    this.delivery = delivery;
  }
  of(threadId: string): Feature | undefined { return this.list.find(f => f.lead?.id === threadId || f.workers.some(t => t.id === threadId) || f.reviewers.some(t => t.id === threadId)); }
}
export const features = new Features();

/** What happens in it now, in a few words. */
export function sayOf(f: Feature): string {
  if (f.ask) return f.ask;
  const t = f.lead;
  if (f.section === "test") return f.pulls.length ? "Review passed. Try it, then merge" : "Try it out";
  if (f.card && (f.section === "done" || !t)) return f.card.reason || (f.section === "done" ? "Completed" : "Nobody is on it");
  if (!t) return "";
  const review = f.reviewers.find(r => ["working", "starting", "cloud_pending", "queued"].includes(r.status) && workerStatus(r, chat.now).label !== "Saved history");
  if (f.card && f.section !== "needs" && review && f.lead?.status !== "working") return review.status === "queued" ? "Waiting for review" : `In review by T${review.number}`;
  const label = workerStatus(t, chat.now)?.label ?? t.status;
  return f.card ? `T${t.number} · ${label}` : (isReviewer(t) ? "Review · " : "") + label;
}

/** Whether a link into the design goes anywhere: the Design tab can be off. */
export const planShown = (projectId: string) => !!designEnabled.on[projectId];
/** The card on the board, or on GitHub in a project without the Design tab. */
export function openCard(projectId: string, f: Feature) {
  if (!f.card) return;
  if (planShown(projectId)) openPlan(projectId, { card: f.card.id });
  else if (f.card.url) void api.openGithub(f.card.url).catch(e => (app.error = String(e)));
}
export function openPart(projectId: string, place: Place) { openPlan(projectId, { part: place.part.id }); }
export function openDoc(projectId: string, doc: string) { openPlan(projectId, { doc }); }
export function openBoard(projectId: string) {
  if (planShown(projectId)) openPlan(projectId, {});
  else app.view = { kind: "project", id: projectId, section: "board" };
}
export function openFeature(projectId: string, f: Feature) {
  if (f.lead) app.view = { kind: "thread", id: f.lead.id, projectId };
  else openCard(projectId, f);
}
