<script lang="ts">
  import { tick, untrack } from "svelte";
  import ZoomImage from "../lib/ZoomImage.svelte";
  import { onEvent, visualUrl, type Item, type Project, type ThreadEvent, type Decision } from "../lib/api.svelte";
  import { app } from "../lib/state.svelte";
  import { readQueue, readEvidence, stillOpen, type Queue, type SharedReview } from "./reviewEvidence";

  let { project, reviewFor }: { project: Project; reviewFor?: (id: string) => SharedReview | null } = $props();
  // The project list is replaced as a whole when it reloads. Only another project starts over.
  const projectId = $derived(project.id);
  let queue = $state.raw<Queue>();
  let evidence = $state.raw<Awaited<ReturnType<typeof readEvidence>>>();
  let selection = $state("");
  let refresh = $state(0);
  let limit = $state(100);
  let failed = $state(false);
  let unread = $state(false);
  let earlier = $state<"" | "loading" | "failed">("");
  let article: HTMLElement;
  let stale = $state(false);
  let checking = $state(false);
  let broken = $state(false);
  const worker = $derived(queue?.workers.find(t => t.id === selection) ?? queue?.workers[0]);
  const task = $derived(worker && queue?.tasks.get(worker.id));
  const shared = $derived.by(() => {
    if (!worker) return null;
    const data = reviewFor?.(worker.id);
    return data?.worker.projectId === project.id && data.worker.id === worker.id &&
      data.evidence.workerId === worker.id && data.worker.generation === (worker.generation ?? null) ? data : null;
  });
  const hold = $derived(queue?.holds?.find(h => h.hold.id === worker?.id));
  const held = $derived(hold || shared?.worker.hold.state === "held");
  // The selector describes the worker's latest review. Once newer work is shown, that review says nothing about it.
  const superseded = $derived(!!evidence && !evidence.latest && !!evidence.latestCommit && evidence.latestCommit !== evidence.commit &&
    shared?.evidence.latest?.revision === evidence.latestCommit);
  const outdated = $derived(stale || !!evidence?.uncertain || !!evidence?.askedSince || !!shared && !superseded && (
    shared.evidence.askedSince || ["stale", "unknown", "unbound"].includes(shared.evidence.binding) ||
    !!shared.evidence.latest && (shared.evidence.latest.revision !== evidence?.commit ||
      shared.evidence.latest.outcome !== evidence?.latest?.status)));
  const reviewFailed = $derived(!!evidence?.failures.length);
  const blocked = $derived(held || reviewFailed || task?.blocked_by.length || task?.stage === "blocked");
  const safeStages = { failed: "Failed", limited: "Usage limit", stopped: "Stopped", needs_you: "Needs you", correcting: "Correcting" };

  let visit = 0;
  $effect(() => {
    const id = projectId;
    selection = "";
    limit = 100;
    const invalidate = () => { stale = true; };
    const subscriptions = [
      onEvent<ThreadEvent>("thread-event", event => {
        if (event.project_id && event.project_id !== id) return;
        if ((!worker || event.thread_id === worker.id) && (event.kind === "status" || event.kind === "process" ||
            ((event.kind === "item" || event.kind === "item_updated") &&
             ["review", "signoff", "assistant", "user"].includes(event.item.kind)))) invalidate();
      }),
      onEvent<{ decision: Decision }>("decision", e => { if (e.decision?.project_id === id) invalidate(); }),
      onEvent("remote-reconnected", invalidate),
    ];
    for (const sub of subscriptions) void sub.catch(invalidate);
    return () => { visit++; for (const sub of subscriptions) void sub.then(stop => stop(), () => {}); };
  });

  $effect(() => {
    refresh;
    queue = undefined;
    failed = stale = false;
    let active = true;
    readQueue(projectId).then(result => {
      if (active) queue = result;
    }, () => { if (active) failed = true; });
    return () => { active = false; };
  });

  $effect(() => {
    evidence = undefined;
    checking = broken = unread = false;
    earlier = "";
    if (!queue || !worker) return;
    let active = true;
    readEvidence(queue, worker, untrack(() => limit)).then(result => {
      if (active) evidence = result;
    }, () => { if (active) unread = true; });
    return () => { active = false; };
  });

  // The page stays as it is, and keeps the keyboard focus, until the longer one is read.
  async function loadEarlier() {
    if (!queue || !worker || !evidence || earlier === "loading") return;
    const from = { queue, worker, evidence };
    const same = () => from.queue === queue && from.worker === worker && from.evidence === evidence;
    earlier = "loading";
    try {
      const result = await readEvidence(queue, worker, limit + 100);
      if (!same()) return;
      const focused = !!document.activeElement?.closest(".earlier");
      limit += 100;
      evidence = result;
      earlier = "";
      checking = broken = false;
      await tick();
      if (focused && !result.older) article.querySelector<HTMLElement>(".evidence")?.focus({ preventScroll: true });
    } catch {
      if (same()) earlier = "failed";
    }
  }

  function openThread(id: string, itemId: string | null = null) {
    if (queue?.projectId === project.id && queue.workers.some(t => t.id === id)) {
      app.focusItem = itemId;
      app.view = { kind: "thread", projectId: project.id, id };
    }
  }

  function chat() {
    app.view = { kind: "project", id: project.id, section: "chat" };
  }

  // Only hand off to the existing timeline DecisionCard. The backend checks
  // the actual branch head, latest request and media when the user answers.
  async function openDecision(d: Decision) {
    if (!worker || checking || earlier === "loading" || outdated || evidence?.decision !== d || project.id !== d.project_id) return;
    const here = visit, checked = evidence;
    checking = true;
    const valid = await stillOpen(d, worker, limit, evidence.revision).catch(() => false);
    // A reply says nothing about evidence that was read again since, or about another worker's.
    if (here !== visit || evidence !== checked || project.id !== d.project_id) return;
    checking = false;
    if (valid && !outdated) chat();
    else stale = true;
  }
</script>

{#snippet arrow()}
  <svg aria-hidden="true" width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6"><path d="M3 13 13 3M4 3h9v9"/></svg>
{/snippet}

{#snippet verdicts(title: string, items: Item[])}
  {#if items.length}
    <h2>{title}</h2>
    <section>
      {#each items as item (item.id)}
        {@const reviewer = queue?.workers.find(t => t.id === item.data?.by_thread)}
        <div class="label">{item.label} · {new Date(item.created_at).toLocaleString()}</div>
        <!-- Keep T567's numbered findings, runs and report ID intact. -->
        <p>{item.text || "No summary recorded."}</p>
        {#if reviewer}<button class="link" onclick={() => openThread(reviewer.id)}>Open reviewer thread {@render arrow()}</button>{/if}
      {/each}
    </section>
  {/if}
{/snippet}

<div class="review" role="region" aria-label="Review dashboard">
  <article bind:this={article}>
    <header>
      <span class="label">Review · {project.name}</span>
      <button onclick={() => refresh++}>Refresh</button>
    </header>
    {#if failed}
      <p role="alert">Review unavailable. Evidence is unconfirmed. Refresh to try again.</p>
    {:else if !queue || queue.projectId !== project.id}
      <p role="status">Loading review…</p>
    {:else if !worker}
      <p>No workers to review in this project.</p>
    {:else}
      <select aria-label="Worker to review" value={worker.id}
        onchange={e => { selection = e.currentTarget.value; limit = 100; }}>
        {#each queue.workers as t (t.id)}
          <option value={t.id}>#{t.number} · {t.title}{queue.tasks.get(t.id)?.archived ? " (archived)" : ""}</option>
        {/each}
      </select>
      {#if stale}
        <p role="alert">Evidence may have changed. Refresh before opening a decision.</p>
      {/if}
      {#if unread}
        <p role="alert">Review unavailable. Evidence is unconfirmed. Refresh to try again.</p>
      {:else if !evidence}
        <p role="status">Loading evidence…</p>
      {:else}
        {@const e = evidence}
        {@const stage = task && Object.hasOwn(safeStages, task.stage) ? safeStages[task.stage as keyof typeof safeStages] : null}
        <div class="line">
          <h1>{worker.title}</h1>
          {#if blocked || stage}<strong class="flag">{blocked ? "Blocked" : stage}</strong>{/if}
        </div>
        <div class="meta">Recorded revision · <code>{e.commit ?? "Unknown"}</code></div>
        <div class="meta">{worker.branch ?? "Branch unknown"} · Live head unconfirmed</div>
        {#if (outdated || e.unresolved) && !stale}<p class="wait">Review evidence is unconfirmed. Check the latest worker messages.</p>{/if}
        <div class="checks">
          <div>Author proof
            <strong>{e.proof && !outdated ? "Reported " + e.proof.result : "Unconfirmed"}</strong>
          </div>
          <div>Independent review
            <strong class:bad={reviewFailed}>{reviewFailed ? "Failed" : e.passed && !outdated ? "Recorded pass" : "Unconfirmed"}</strong>
          </div>
          <div>Visual sign-off
            <strong class:wait={e.pending.length > 0}>{e.pending.length ? "Waiting for you" : e.signoff?.status === "changes" ? "Changes requested" : "Unconfirmed"}</strong>
          </div>
        </div>
        {#if !task}<p class="meta">Dependency details unavailable.</p>{/if}
        {#if !held && (!queue.holds || queue.moreHolds)}<p class="meta">Hold status unconfirmed.</p>{/if}
        {#if held || task?.untracked || worker.error || task?.blocked_by.length || task?.queue_phase}
          <h2>Blockers and queue</h2>
          <section>
            {#if hold}
              <p>Dispatch hold · {hold.hold.phase.replaceAll("_", " ")} · Attempt {hold.hold.attempt}</p>
              <p>{hold.next_action}</p>
            {:else if shared?.worker.hold.state === "held"}
              <p>Dispatch hold · {shared.worker.hold.phase.replaceAll("_", " ")}</p>
              <p>{shared.worker.hold.nextAction ?? "Inspect this hold in Settings."}</p>
            {/if}
            {#if worker.error}<p>{worker.error}</p>{/if}
            {#if task?.untracked}<p>{task.untracked}</p>{/if}
            {#if task?.queue_phase}<p>Queue · {task.queue_phase}</p>{/if}
            {#each task?.blocked_by ?? [] as id}
              {@const dependency = queue.workers.find(t => t.id === id)}
              {#if dependency}<button class="link" onclick={() => openThread(id)}>Waiting on #{dependency.number} · {dependency.title} {@render arrow()}</button>
              {:else}Waiting on an unavailable worker{/if}
            {/each}
          </section>
        {/if}
        {@render verdicts("Blocking findings", e.failures)}
        {@render verdicts("Review notes", e.passes)}
        {#if e.pending.length || e.signoff}
          <h2>Visual decision</h2>
          <section>
            {#if e.decision}
              {@const d = e.decision}
              <div class="picture">
                {#if e.preview && !broken}
                  <ZoomImage src={visualUrl(e.preview.id)} alt={e.preview.caption || "Visual for review"} onerror={() => broken = true}/>
                {:else}<span class="meta">Preview unavailable</span>{/if}
                <div>
                  <div class="label">{d.asked_by} · {d.images.length} {d.images.length === 1 ? "visual" : "visuals"}</div>
                  <p>{d.question}</p>
                  <button class="link" disabled={outdated || checking || earlier === "loading"} onclick={() => openDecision(d)}>
                    {checking ? "Checking request…" : "View decision in project chat"} {@render arrow()}
                  </button>
                </div>
              </div>
            {:else if e.pending.length}
              Check the latest request and visuals in project chat.
            {/if}
            {#if e.signoff}<p class="meta">Recorded response · {e.signoff.text} Current validity unconfirmed.</p>{/if}
          </section>
        {/if}
        <h2 class="evidence" tabindex="-1">Evidence</h2>
        {#if e.proof}
          <section>
            <b>Worker report · {e.proof.result}</b>
            <p class="meta">Unverified claim · Tree <code>{e.proof.tree}</code></p>
            {#each e.proof.rows as row}<p class="run">{row}</p>{:else}No test breakdown supplied.{/each}
          </section>
        {:else}
          <p class="meta">No matching Council proof report in the loaded messages.</p>
        {/if}
        {#if e.history.length || e.other.length}
          <h2>Other and outdated evidence</h2>
          {#each e.other as d (d.id)}
            <p>{d.concept_only ? "Concept only · No publication approval" : "Separate visual request"} · <code>{d.signoff_sha ?? "No revision"}</code></p>
          {/each}
          {#each e.history as record (record.item.id)}
            <details>
              <summary>{record.proof ? "Worker report" : record.item.label} · <code>{record.commit?.slice(0, 10) ?? "Unknown"}</code> · {record.invalid || record.unidentified ? "Unconfirmed or invalidated" : "Excluded"}</summary>
              <code>{record.commit ?? "No revision"}</code>
              <p>{record.item.text}</p>
              <button class="link" onclick={() => openThread(worker!.id, record.item.id)}>Open source {@render arrow()}</button>
            </details>
          {/each}
        {/if}
        {#if e.older}
          <button class="earlier" aria-disabled={earlier === "loading"} onclick={loadEarlier}>{earlier === "loading" ? "Loading earlier evidence…" : "Load earlier evidence"}</button>
          {#if earlier === "failed"}<p role="alert">Earlier evidence couldn't be loaded.</p>{/if}
        {/if}
        <footer>
          <button class="link" onclick={() => openThread(worker!.id)}>Worker thread {@render arrow()}</button>
          <button class="link" onclick={chat}>Project chat {@render arrow()}</button>
        </footer>
      {/if}
    {/if}
  </article>
</div>

<style>
  .review { background: var(--bg); color: var(--text); flex: 1; height: 100%; min-width: 0; min-height: 0; overflow: auto; container-type: inline-size; }
  article { width: min(770px, 92%); margin: 1.5em auto 3em; overflow-wrap: anywhere; }
  header, footer, .line, .picture { display: flex; align-items: center; gap: 1em; flex-wrap: wrap; }
  header, .line { justify-content: space-between; }
  .label { font-size: .8em; font-weight: 700; letter-spacing: .1em; text-transform: uppercase; color: var(--accent); }
  select { width: 100%; margin: .8em 0; color: var(--text); background: var(--surface); padding: .6em; }
  h1 { font-size: 1.75em; margin: .3em 0; line-height: 1.3; }
  h2 { font-size: 1.2em; margin: 1.3em 0 .55em; }
  .meta { font-size: .9em; color: var(--muted); }
  code, .run { font-family: var(--mono); letter-spacing: normal; word-spacing: normal; white-space: pre-wrap; }
  .checks { display: grid; grid-template-columns: repeat(3, 1fr); border-block: 1px solid var(--border); margin: 1.4em 0; padding: 1em 0; }
  .checks div + div { border-left: 1px solid var(--border); padding-left: 1em; }
  strong { display: block; color: var(--muted); font-weight: 680; }
  .bad, .flag { color: var(--bad); }
  .flag { background: color-mix(in srgb, var(--bad) 10%, transparent); padding: .15em .65em; border-radius: 7px; }
  .wait, [role="alert"] { color: var(--warn); }
  section { border: 1px solid var(--border); background: var(--surface); padding: 1.2em; border-radius: 14px; }
  p { white-space: pre-wrap; margin: .45em 0; }
  .picture > :global(.zoomable) { width: min(100%, 200px); }
  .picture :global(.zoomable img) { width: 100%; border-radius: 8px; max-height: 14em; object-fit: contain; }
  .picture div { flex: 1 1 15em; min-width: 0; }
  .link { color: var(--accent); font-weight: 650; background: transparent; border: none; padding: .45em 0; white-space: normal; text-align: left; }
  svg { vertical-align: middle; }
  .link:hover { text-decoration: underline; }
  footer, details { border-top: 1px solid var(--border); padding-top: .8em; margin-top: 1em; }
  summary { cursor: pointer; }
  :is(button, select, summary):focus-visible { outline: 3px solid var(--accent); outline-offset: 3px; }
  @container (max-width: 650px) {
    .checks { display: block; padding: .5em 0; }
    .checks div, .checks div + div { display: flex; justify-content: space-between; flex-wrap: wrap; gap: .3em; padding: .45em 0; border: none; }
    section { padding: 1em; }
    .picture > :global(.zoomable) { width: 100%; }
    button, select, summary { min-height: 44px; }
  }
</style>
