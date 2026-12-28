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
  // Who can give an independent verdict (`eligible_reviewer`): a read-only worker or the project's second seat.
  const reviewers = new Set(threads.filter(t => t.project_id === projectId && t.kind !== "coordinator" && (t.profile ?? "read_only") === "read_only").map(t => t.id));
  return { workers, reviewers, tasks, requests, projectId,
    holds: holds?.holds.filter(h => h.hold.project === projectId), moreHolds: holds?.next != null };
}

export type Queue = Awaited<ReturnType<typeof readQueue>>;

function sha(value: unknown) {
  return typeof value === "string" && /^(?!0{40}$)[a-f0-9]{40}$/.test(value) ? value : null;
}

const timeValid = (at: number) => Number.isSafeInteger(at) && at > 0 && at <= Date.now() + 5000;

// Council accepts an answer to a worker's latest request only (`resolve_signoff`), whatever that one is about.
// Null when the times don't single one out.
function newestRequest(requests: Decision[]) {
  const newest = Math.max(...requests.map(d => d.ts));
  const top = requests.filter(d => d.ts === newest);
  return top.length === 1 && requests.every(d => timeValid(d.ts)) ? top[0] : null;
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
  // As `eligible_reviewer`: read-only, and not assigned to another worker.
  const eligible = (id: string) => queue.reviewers.has(id) && (queue.tasks.get(id)?.review_of ?? worker.id) === worker.id;
  const records = items.flatMap((item, index) => {
    const proof = authorReport(item);
    if (!proof && item.kind !== "review" && item.kind !== "signoff") return [];
    const data = item.data;
    const commit = proof?.commit ?? sha(data?.commit);
    const invalid = !proof && (item.status === "stale" || data?.invalidated || !worker.branch || data?.branch !== worker.branch ||
      (item.kind === "review" && data?.expected_sha !== commit));
    const by = item.kind === "review" ? data?.by_thread : null;
    const reviewer: string | null = typeof by === "string" && by && by !== worker.id ? by : null;
    // Verdicts belong to the account that gave them. Records without one go by their thread, as in `decide`.
    const account = data?.by_account;
    const identity = reviewer && (typeof account === "string" && account ? "account:" + account : "thread:" + reviewer);
    // A pass needs a reviewer that is still known. Without one it is shown, but never counts.
    const unidentified = item.kind === "review" && (!reviewer || (data?.passed === true && !eligible(reviewer)));
    const verdict = invalid || item.kind !== "review" ? null : item.status === "failed" && data?.passed === false ? "failed"
      : item.status === "passed" && data?.passed === true ? "passed" : null;
    return [{ item, index, proof, commit, reviewer, identity, unidentified, verdict, invalid: !!invalid, at: item.created_at }];
  });
  // A recorded revision is a scope for reading, never a claim about live HEAD.
  const reviews = records.filter(r => r.item.kind === "review");
  const last = reviews.at(-1);
  const recent = [...records.filter(r => !r.proof),
    ...requests.filter(d => !d.concept_only).map(d => ({ commit: sha(d.signoff_sha), at: d.ts }))]
    .filter(r => r.commit && timeValid(r.at)).reverse().sort((a, b) => b.at - a.at);
  const commit = recent[0]?.commit ?? records.filter(r => r.proof).at(-1)?.commit ?? null;
  const matching = records.filter(r => commit && r.commit === commit).reverse();
  // Newest first, like `matching`. Only this commit's own reviews say anything about its evidence:
  // one of an earlier commit, and the correction that followed it, are history.
  const own = matching.filter(r => r.item.kind === "review");
  const task = queue.tasks.get(worker.id);
  const dashboardReview = task?.latest_review;
  const ahead = dashboardReview && (!last || dashboardReview.at > last.at) ? dashboardReview : null;
  const latestCommit = ahead ? sha(ahead.commit) : last?.commit ?? null;
  const newest = recent[0]?.at ?? 0;
  const conflict = own.some(o => !timeValid(o.at) || reviews.some(r => r.index > o.index && r.at < o.at));
  // A latest review without a commit, or that can't be placed before this commit's evidence, may be about it or a newer one.
  const unplaced = !!last && last.commit !== commit && (!last.commit || !timeValid(last.at) || last.at > newest);
  const unread = !!ahead && (!latestCommit || latestCommit === commit || ahead.at >= newest);
  const uncertain = !!(conflict || unplaced || unread || own[0]?.invalid);
  const askedAfter = (r: { index: number }) => items.slice(r.index + 1).some(i => i.kind === "user" && i.status !== "failed");
  const askedSince = own.length > 0 && askedAfter(own[0]);

  // As `critical_verdicts`: each account's latest verdict counts, from whichever thread. For a pass the identity
  // is used up before the verdict is checked, so an invalidated one never brings back that reviewer's previous
  // pass. A thread that switched accounts gives one pass at most.
  const newestBy = (key: "identity" | "reviewer") => (r: typeof own[number]) => !r[key] || own.find(o => o[key] === r[key]) === r;
  const passes = own.filter(newestBy("identity")).filter(newestBy("reviewer")).filter(r => !r.unidentified && r.verdict === "passed");
  const failedVerdict = (i: Item) => i.data?.passed !== true || i.status === "failed";
  // A failure stands until the same reviewer, still eligible, gives a later valid verdict on this commit.
  // One that names no commit may be about this one.
  const standing = [...own, ...reviews.filter(r => !r.commit && r.item.data?.invalidated !== true)].filter(r => failedVerdict(r.item) &&
    !own.some(o => o.verdict && eligible(o.reviewer ?? "") && o.identity === r.identity && o.index > r.index));
  const failures = standing.filter(r => r.commit && r.reviewer && r.verdict === "failed");
  // A failure that can't be attributed, was invalidated or isn't loaded doesn't count as one, but no pass outweighs it.
  const loadedFailures = reviews.filter(r => r.item.data?.invalidated !== true && failedVerdict(r.item)).length;
  const unresolved = standing.length > failures.length ||
    (view.has_older && (!task || task.reviews_failed > loadedFailures));
  const passed = !failures.length && !unresolved && last?.commit === commit && passes.some(r => !askedAfter(r));
  const proof = matching.find(r => r.proof)?.proof;
  const signoff = matching.find(r => !r.invalid && r.item.kind === "signoff")?.item;
  const shown = new Set([...failures, ...passes]);
  const history = records.filter(r => !shown.has(r) && r.item !== signoff && (!proof || r.proof !== proof));
  const pending = requests.filter(d => commit && !d.concept_only && d.signoff_sha === commit && timeValid(d.ts));
  const newestOpen = newestRequest(requests);
  // Only the latest request can be answered, so a recorded answer ends every request made before it.
  const answered = items.some(i => i.kind === "signoff" && !(newestOpen && i.created_at < newestOpen.ts));
  const decision = newestOpen && pending.includes(newestOpen) && newestOpen.images.length > 0 && !answered ? newestOpen : null;
  const other = requests.filter(d => decision ? d !== decision : !pending.includes(d));
  const image = decision?.images[0] ? await api.visualGet(decision.images[0]).catch(() => null) : null;
  const preview = image && image.project_id === queue.projectId && image.thread_id === worker.id && image.id === decision?.images[0] &&
    image.mime.startsWith("image/") ? image : null;

  return { revision: view.revision, commit, proof, latest: own[0]?.item, latestCommit, failures: failures.map(r => r.item),
    passes: passes.map(r => r.item), passed, unresolved, askedSince, uncertain, signoff, history, pending, other, decision, preview, older: view.has_older };
}

export async function stillOpen(d: Decision, worker: Thread, limit: number, revision: string) {
  const [view, requests] = await Promise.all([api.threadGet(worker.id, limit, revision), api.decisionsOpen()]);
  if (!revision || view.revision !== revision || !view.unchanged || view.thread.project_id !== d.project_id ||
      view.thread.id !== worker.id || view.thread.generation !== worker.generation || view.thread.branch !== worker.branch) return false;
  const open = requests.filter(row => row.project_id === d.project_id &&
    row.signoff_for === d.signoff_for && row.answer === null);
  const fresh = newestRequest(open);
  return !!fresh && fresh.id === d.id && fresh.ts === d.ts && fresh.thread_id === d.thread_id &&
    !fresh.concept_only && fresh.signoff_sha === d.signoff_sha && fresh.question === d.question &&
    JSON.stringify(fresh.images) === JSON.stringify(d.images);
}
