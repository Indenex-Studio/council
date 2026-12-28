import { api, isRemote, type Decision, type Item, type Thread } from "../lib/api.svelte";

// Structural subset of T615 ReviewData. The shell can supply
// id => selectReview(model, id) without a build dependency on its branch.
export interface SharedReview {
  worker: {
    id: string; projectId: string; generation: number | null;
    hold: { state: "none" | "unknown" } | { state: "held"; phase: string; nextAction: string | null };
  };
  evidence: {
    workerId: string; binding: string; askedSince: boolean | null;
    latest: { revision: string | null; outcome: string } | null;
  };
}

// The dashboard is desktop-only. Remote still has project threads and their timeline.
export async function readQueue(projectId: string) {
  const [threads, decisions, dashboard, holds] = await Promise.all([
    api.threadsList(projectId), api.decisionsOpen(),
    isRemote ? null : api.orchestrationDashboard(projectId).catch(() => null),
    isRemote ? null : api.orchestrationHolds(null).catch(() => null),
  ]);
  const workers = threads.filter(t => t.project_id === projectId && t.kind === "worker");
  const tasks = new Map((dashboard?.project_id === projectId ? dashboard.tasks : []).map(t => [t.id, t]));
  const requests = decisions.filter(d => d.project_id === projectId && d.answer === null && d.signoff_for);
  const pending = new Set(requests.map(d => d.signoff_for));
  function priority(t: Thread) {
    const task = tasks.get(t.id);
    if (pending.has(t.id)) return 0;
    if (task?.archived || task?.review_of) return 4;
    if (task?.latest_review?.passed === false || task?.blocked_by.length) return 1;
    return task?.latest_review || t.visual ? 2 : 3;
  }
  workers.sort((a, b) => priority(a) - priority(b) || b.number - a.number);
  return { workers, tasks, requests, projectId,
    holds: holds?.holds.filter(h => h.hold.project === projectId), moreHolds: holds?.next != null };
}

export type Queue = Awaited<ReturnType<typeof readQueue>>;

function sha(value: unknown) {
  return typeof value === "string" && /^(?!0{40}$)[a-f0-9]{40}$/.test(value) ? value : null;
}

// Match scripts/proof.py's pasted Markdown only as a worker claim. Never
// infer a verdict from prose, test counts, or the opaque timeline revision.
function authorReport(item: Item) {
  if (item.kind !== "assistant") return null;
  const match = /^\*\*Council proof: (PASS|FAIL)\*\*\n\nCommit `([a-f0-9]{40})`, tree `([a-f0-9]{40})`, on top of /m.exec(item.text);
  if (!match || !sha(match[2]) || !sha(match[3])) return null;
  const lines = item.text.slice(match.index + match[0].length).split("\n");
  const rows: string[] = [];
  const start = lines.indexOf("| Check | Result | Time |");
  if (start >= 0 && lines[start + 1] === "|---|---|---|") {
    for (const line of lines.slice(start + 2)) {
      if (!/^\| .+ \| (?:pass|\*\*FAIL\*\*): /.test(line)) break;
      rows.push(line.slice(2, -2).replaceAll("**", ""));
    }
  }
  return { result: match[1], commit: match[2], tree: match[3], rows };
}

export async function readEvidence(queue: Queue, worker: Thread, limit: number) {
  const view = await api.threadGet(worker.id, limit);
  if (view.thread.project_id !== queue.projectId || view.thread.id !== worker.id ||
      view.thread.kind !== "worker" || view.thread.branch !== worker.branch ||
      view.thread.generation !== worker.generation || view.unchanged) {
    throw new Error("Worker changed");
  }
  const items = view.items.filter(i => i.thread_id === worker.id);
  const requests = queue.requests.filter(d => d.signoff_for === worker.id);
  const records = items.flatMap(item => {
    const proof = authorReport(item);
    if (!proof && item.kind !== "review" && item.kind !== "signoff") return [];
    const data = item.data;
    const commit = proof?.commit ?? sha(data?.commit);
    const invalid = !proof && (item.status === "stale" || data?.invalidated || !worker.branch || data?.branch !== worker.branch ||
      (item.kind === "review" && data?.expected_sha !== commit));
    return [{ item, proof, commit, invalid: !!invalid, at: item.created_at }];
  });
  // A recorded revision is a scope for reading, never a claim about live HEAD.
  const reviews = records.filter(r => r.item.kind === "review");
  const last = reviews.at(-1);
  const timeValid = (at: number) => Number.isSafeInteger(at) && at > 0 && at <= Date.now() + 5000;
  const conflict = last && reviews.some(r => !timeValid(r.at) || r.at > last.at);
  const dashboardReview = queue.tasks.get(worker.id)?.latest_review;
  const ahead = dashboardReview && (!last || dashboardReview.at > last.at);
  const askedSince = last && items.slice(items.indexOf(last.item) + 1).some(i => i.kind === "user" && i.status !== "failed");
  const recent = [...records.filter(r => !r.proof),
    ...requests.filter(d => !d.concept_only).map(d => ({ commit: sha(d.signoff_sha), at: d.ts }))]
    .filter(r => r.commit && timeValid(r.at)).reverse().sort((a, b) => b.at - a.at);
  const commit = recent[0]?.commit ?? records.filter(r => r.proof).at(-1)?.commit ?? null;
  // Never fall back to a previous pass when a later verdict was invalidated.
  const matching = records.filter(r => commit && r.commit === commit).reverse();
  const review = last && !ahead && !conflict && !last.invalid && commit && last.commit === commit ? last.item : undefined;
  const proof = matching.find(r => r.proof)?.proof;
  const signoff = matching.find(r => !r.invalid && r.item.kind === "signoff")?.item;
  const history = records.filter(r => r.item !== review && r.item !== signoff && (!proof || r.proof !== proof));
  const pending = requests.filter(d => commit && !d.concept_only && d.signoff_sha === commit && timeValid(d.ts));
  const other = requests.filter(d => !pending.includes(d));
  const decision = pending.length === 1 && requests.length === 1 && pending[0].images.length > 0 ? pending[0] : null;
  const image = decision?.images[0] ? await api.visualGet(decision.images[0]).catch(() => null) : null;
  const preview = image && image.project_id === queue.projectId && image.thread_id === worker.id && image.id === decision?.images[0] &&
    image.mime.startsWith("image/") ? image : null;

  const uncertain = !!(conflict || ahead || last?.invalid || (last && !last.commit));
  return { revision: view.revision, commit, proof, review, askedSince, uncertain, signoff, history, pending, other, decision, preview, older: view.has_older };
}

export async function stillOpen(d: Decision, worker: Thread, limit: number, revision: string) {
  const [view, requests] = await Promise.all([api.threadGet(worker.id, limit, revision), api.decisionsOpen()]);
  if (!revision || view.revision !== revision || !view.unchanged || view.thread.project_id !== d.project_id ||
      view.thread.id !== worker.id || view.thread.generation !== worker.generation || view.thread.branch !== worker.branch) return false;
  const open = requests.filter(row => row.project_id === d.project_id &&
    row.signoff_for === d.signoff_for && row.answer === null);
  const [fresh] = open;
  return open.length === 1 && fresh.id === d.id && fresh.thread_id === d.thread_id &&
    !fresh.concept_only && fresh.signoff_sha === d.signoff_sha && fresh.question === d.question &&
    JSON.stringify(fresh.images) === JSON.stringify(d.images);
}
