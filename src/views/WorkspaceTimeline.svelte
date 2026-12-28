<script module lang="ts">
  /** How much history one visit reads. Nothing here asks on a schedule. */
  const CHAT_ITEMS = 200, WORKERS = 6, WORKER_ITEMS = 60, PAGE = 50;
  const icons = {
    image: "M4 4H20V20H4ZM4 17L9 12 13 16 16 13 20 17M14.5 8.5H14.6",
    chat: "M4 4H20V17H9L4 21Z",
    check: "M4 12l5 5L20 6",
    idea: "M9 18H15M10 21H14M9 18C9 15 6 13.5 6 9.5a6 6 0 0 1 12 0C18 13.5 15 15 15 18",
    warn: "M12 3L22 20H2ZM12 9V14M12 17V17.1",
    log: "M12 7V12L15 14M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0",
    go: "M4 12H20M14 6L20 12 14 18",
  };
</script>

<script lang="ts">
  import { untrack } from "svelte";
  import {
    api, isRemote, onEvent, remoteState,
    type OrchestrationDashboard, type Parked, type Project, type ProjectChat, type ThreadEvent, type ThreadView, type Visual,
  } from "../lib/api.svelte";
  import { projects } from "../lib/projects.svelte";
  import { replyTime } from "../lib/replyTime";
  import { app, type View } from "../lib/state.svelte";
  import { attention, buildProjectModel, selectTimeline } from "../lib/ui131/data";

  type Tab = "activity" | "inbox";
  let { project, tab: initial = "activity" }: { project: Project; tab?: Tab } = $props();
  const uid = $props.id();
  // The project list is replaced as a whole when it reloads. Only another project starts over.
  const projectId = $derived(project.id);
  let tab = $derived<Tab>(initial);
  let limit = $state(PAGE);

  let chat = $state.raw<ProjectChat | null>(null);
  let views = $state.raw<ThreadView[]>([]);
  let dashboard = $state.raw<OrchestrationDashboard | null>(null);
  let visuals = $state.raw<Visual[] | null>(null);
  let parked = $state.raw<Parked[] | null>(null);
  /** What couldn't be read, by name. */
  let failed = $state.raw<string[]>([]);
  let loading = $state(true);
  /** Something happened since this page was read. */
  let outdated = $state(false);
  let visit = 0;
  /** Whether the worker list was there when this page was read. */
  let listed = false;

  async function load(id: string) {
    const mine = ++visit;
    loading = true;
    outdated = false;
    listed = !!projects.threads[id];
    const missing: string[] = [];
    async function read<T>(name: string, request: Promise<T>, use: (value: T) => void) {
      try {
        const value = await request;
        if (mine === visit) use(value);
      } catch {
        missing.push(name);
      }
    }
    const recent = [...(projects.threads[id] ?? [])].filter(t => t.kind === "worker" && t.status !== "queued")
      .sort((a, b) => (b.updated_at ?? 0) - (a.updated_at ?? 0)).slice(0, WORKERS);
    const threads: ThreadView[] = [];
    await Promise.all([
      read("project chat", api.projectChat(id, CHAT_ITEMS), v => chat = v),
      read("visuals", api.visualsList(id), v => visuals = v),
      read("parked ideas", api.parkedList(id), v => parked = v),
      ...isRemote ? [] : [read("worker reviews", api.orchestrationDashboard(id), v => dashboard = v)],
      ...recent.map(t => read(`thread ${t.number}`, api.threadGet(t.id, WORKER_ITEMS), v => threads.push(v))),
    ]);
    if (mine !== visit) return;
    views = threads;
    failed = missing;
    loading = false;
  }

  $effect(() => {
    const id = projectId;
    untrack(() => {
      chat = dashboard = visuals = parked = null;
      views = [];
      failed = [];
      limit = PAGE;
      void load(id);
    });
    const late = () => { outdated = true; };
    const mine = (e: { project_id?: string }) => { if (e?.project_id === id) late(); };
    const subscriptions = [
      onEvent<ThreadEvent>("thread-event", e => {
        const known = e.project_id ? e.project_id === id : projects.threads[id]?.some(t => t.id === e.thread_id) ||
          [chat?.coordinator?.id, chat?.reviewer?.id].includes(e.thread_id);
        if (known && (e.kind === "item" || e.kind === "item_updated") && !["user", "assistant", "tool"].includes(e.item.kind)) late();
      }),
      onEvent("visual", late),
      onEvent("parked-changed", mine),
      onEvent("remote-reconnected", late),
    ];
    for (const s of subscriptions) void s.catch(late);
    return () => {
      visit++;
      for (const s of subscriptions) void s.then(stop => stop(), () => {});
    };
  });

  // Opened before the worker list arrived: read again with the workers.
  $effect(() => {
    const id = projectId;
    if (projects.threads[id] && !listed) untrack(() => void load(id));
  });

  // Open decisions come from the store alone. A chat read before one was closed still lists it.
  const open = $derived(projects.openDecisions.filter(d => d.project_id === projectId && d.answer == null));
  const model = $derived(buildProjectModel({
    projectId, now: Date.now(), connected: !remoteState.offline, project,
    workers: projects.workers, dashboard, visuals, decisions: open,
    chat: chat && { ...chat, decisions: [] }, views: views.map(v => ({ ...v, decisions: [] })),
  }));

  interface Entry {
    id: string; at: number | null; icon: keyof typeof icons; from: string; title: string; detail: string; status: string;
    action: string; go: () => void;
  }
  const first = (text: string) => {
    const [title, ...rest] = text.trim().split("\n");
    return { title: title.replace(/^\[Council\]\s*|^#+\s*|\*\*|`/g, ""), detail: rest.join("\n").trim() };
  };
  const words = (value: string | null) => value ? value.replaceAll("_", " ") : "";
  const sentence = (value: string) => value.charAt(0).toUpperCase() + value.slice(1);
  const outcomes: Record<string, string> = { passed: "Review passed", failed: "Review failed", stale: "Outdated review" };
  const headings: Partial<Record<string, string>> = { approval: "Permission request", denied: "Permission denied", error: "Error", publication: "Published" };
  const symbols: Partial<Record<string, keyof typeof icons>> = {
    visual: "image", signoff: "check", review: "check", publication: "check", decision: "chat", approval: "chat", error: "warn", denied: "warn",
  };
  function visitLink(view: View, item: string | null = null) {
    app.focusItem = item;
    app.view = view;
  }
  const section = (name: "chat" | "visuals" | "parking"): View => ({ kind: "project", id: projectId, section: name });
  const worker = (id: string | null) => {
    const w = id ? model.workerById.get(id) : undefined;
    return w ? `${w.number === null ? "" : `T${w.number} `}${w.title}` : "";
  };

  const entries = $derived.by(() => {
    const out = selectTimeline(model, { limit: Infinity }).events.map((e): Entry => {
      const heading = e.kind === "review" ? outcomes[e.status ?? ""] ?? "Review, result unknown" :
        e.kind === "action" ? sentence(words(e.label)) : headings[e.kind];
      const text = heading ? { title: heading, detail: e.text } : first(e.text);
      const link = e.link;
      const asked = e.kind === "decision";
      return {
        id: e.id, at: e.at, ...text, icon: e.kind === "review" && e.status !== "passed" ? "warn" : symbols[e.kind] ?? "log",
        title: text.title || (e.kind === "visual" ? "Shared a visual" : words(e.kind)),
        from: (["action", "approval", "denied"].includes(e.kind) ? "" : e.label) || worker(e.workerId) || "Council",
        status: asked ? "Open" : e.kind === "visual" ? { approved: "Approved", changes: "Changes requested" }[e.status ?? ""] ?? "" :
          e.kind === "approval" ? sentence(words(e.status)) : "",
        action: asked ? "Review decision" : e.kind === "visual" ? "Open in Studio" : link.view.kind === "thread" ? "Open thread" : "Full conversation",
        go: () => asked ? show("inbox") : e.kind === "visual" ? visitLink(section("visuals")) : visitLink(link.view, link.itemId),
      };
    });
    for (const p of parked ?? []) {
      if (p.project_id !== projectId) continue;
      out.push({
        id: "parked:" + p.id, at: p.created_at > 0 && p.created_at <= model.now + 5000 ? p.created_at : null, icon: "idea",
        from: p.by_label, title: p.title, detail: p.detail, status: "Parked idea", action: "Open in Parking lot", go: () => visitLink(section("parking")),
      });
    }
    return out.sort((a, b) => (b.at ?? -1) - (a.at ?? -1));
  });
  const today = $derived(new Date(model.now).toDateString());
  const days = $derived.by(() => {
    const groups: { key: string; label: string; entries: Entry[] }[] = [];
    for (const e of entries.slice(0, limit)) {
      const d = e.at === null ? null : new Date(e.at);
      const key = d?.toDateString() ?? "";
      if (groups.at(-1)?.key !== key) {
        const date = d?.toLocaleDateString([], { day: "numeric", month: "long", ...(d.getFullYear() === new Date(model.now).getFullYear() ? {} : { year: "numeric" }) });
        groups.push({ key, label: !date ? "Time not recorded" : key === today ? `Today · ${date}` : date, entries: [] });
      }
      groups.at(-1)!.entries.push(e);
    }
    return groups;
  });

  /** The questions, and workers that wait without one. Newest first. */
  const inbox = $derived.by(() => {
    const byId = new Map(model.decisions.map(d => [d.id, d]));
    const raw = new Map(open.map(d => [d.id, d]));
    return attention(model).filter(a => ["decision", "signoff", "approval", "answer"].includes(a.kind)).map(a => {
      const id = a.key.slice(a.kind.length + 1);
      const d = byId.get(id), source = raw.get(id);
      const text = first(a.text);
      const options = source?.options?.length ? "Options: " + source.options.map((o, i) => i === source.recommended ? `${o} (recommended)` : o).join(", ") : "";
      const kind = d ? { signoff: "Visual approval", concept: "Concept approval", question: "Question" }[d.kind] : a.kind === "approval" ? "Permission request" : "Waiting for you";
      const thread = worker(a.workerId);
      return {
        id: a.key, at: a.at, kind, icon: (d && d.kind !== "question" ? "image" : "chat") as keyof typeof icons,
        title: text.title || "Waiting for your answer", detail: [text.detail, options].filter(Boolean).join("\n"),
        from: [d?.askedBy, a.kind === "answer" ? thread.replace(text.title, "").trim() : thread].filter(Boolean).join(" · ") || (a.workerId ? "Worker" : "Project chat"),
        // The exact text Council recorded, also when it isn't a full commit.
        revision: d?.kind === "signoff" ? source?.signoff_sha || "Not recorded" : "",
        decision: !!d,
        conversation: d?.workerId ? () => visitLink({ kind: "thread", id: d.workerId!, projectId }) : null,
        action: d ? d.kind === "question" ? "View question" : "Review visuals" : "Open request",
        // Decisions are answered on their card in the project chat, which checks them again.
        go: () => d ? visitLink(section("chat")) : visitLink(a.link.view, a.link.itemId),
      };
    }).sort((a, b) => (b.at ?? -1) - (a.at ?? -1));
  });
  const held = $derived(projects.decisionsStale);

  const tabs = $derived([["activity", "Activity"], ["inbox", "Decision inbox"]] as const);
  let strip: HTMLElement;
  function show(next: Tab) {
    tab = next;
    strip.querySelector<HTMLElement>(`#${uid}-${next}`)?.focus();
  }
  function keys(e: KeyboardEvent) {
    const next = { ArrowLeft: "other", ArrowRight: "other", Home: "activity", End: "inbox" }[e.key];
    if (!next || e.ctrlKey || e.metaKey || e.altKey) return;
    e.preventDefault();
    show(next === "other" ? tab === "activity" ? "inbox" : "activity" : next as Tab);
  }
</script>

{#snippet icon(name: keyof typeof icons, size = 20)}
  <svg width={size} height={size} viewBox="0 0 24 24" aria-hidden="true"><path d={icons[name]} /></svg>
{/snippet}
{#snippet clock(at: number | null)}
  {@const time = replyTime(at, at === null ? "" : new Date(at).toDateString())}
  {#if time}<time datetime={time.iso} title={time.full}>{time.short}</time>{:else}<span class="time">Time unknown</span>{/if}
{/snippet}
{#snippet dated(at: number | null)}
  {@const time = replyTime(at, today)}
  {#if time}<time datetime={time.iso} title={time.full}>{time.short}</time>{:else}<span class="time">Time unknown</span>{/if}
{/snippet}

<div class="page">
  <div class="column">
    <h1>Timeline</h1>
    <div class="tabs" role="tablist" aria-label="Timeline" bind:this={strip}>
      {#each tabs as [id, label] (id)}
        <button role="tab" id="{uid}-{id}" aria-selected={tab === id} aria-controls="{uid}-panel" tabindex={tab === id ? 0 : -1}
          onclick={() => tab = id} onkeydown={keys}>{label}{#if id === "inbox" && inbox.length}<span class="count">{inbox.length}</span>{/if}</button>
      {/each}
    </div>
    <div id="{uid}-panel" role="tabpanel" aria-labelledby="{uid}-{tab}">
      {#if projects.error}<p class="notice" role="alert">{projects.error}</p>{/if}
      {#if remoteState.offline}<p class="notice" role="status">Disconnected. This may be out of date.</p>{/if}
      {#if failed.length || outdated && !loading}
        <div class="notice" role="status">
          <span>{failed.length ? `Couldn't read: ${failed.join(", ")}.` : "There is newer activity."}</span>
          <button onclick={() => load(projectId)} disabled={loading || remoteState.offline}>{failed.length ? "Retry" : "Refresh"}</button>
        </div>
      {/if}
      {#if tab === "activity"}
        {#each days as day (day.key)}
          <section>
            <h2>{day.label}</h2>
            <ol>
              {#each day.entries as e (e.id)}
                <li>
                  <span class="mark">{@render icon(e.icon)}</span>
                  <div class="body">
                    <div class="line"><span class="from">{e.from}</span>{@render clock(e.at)}</div>
                    <h3>{e.title}</h3>
                    {#if e.detail}<p class="detail">{e.detail}</p>{/if}
                    {#if e.status}<p class="state">{e.status}</p>{/if}
                    <button class="link" onclick={e.go}>{e.action}{@render icon("go", 17)}</button>
                  </div>
                </li>
              {/each}
            </ol>
          </section>
        {:else}
          <p class="empty" role="status">{loading ? "Loading activity…" : failed.length ? "No activity could be shown." : "No recorded activity yet."}</p>
        {/each}
        {#if entries.length > limit}<button class="more" onclick={() => limit += PAGE}>Show {Math.min(PAGE, entries.length - limit)} more</button>
        {:else if entries.length && !loading}<p class="bounds">Shows the latest entries of the project chat and of the {WORKERS} workers updated last. Older ones are in their conversations.</p>{/if}
      {:else}
        {#if held && inbox.length}<p class="notice" role="status">Waiting to confirm that these are still open. You can read them, but not open a decision yet.</p>{/if}
        {#each inbox as card (card.id)}
          <article>
            <div class="line"><span class="from">{@render icon(card.icon)}{card.kind}</span>{@render dated(card.at)}</div>
            <h3>{card.title}</h3>
            <p class="by">{card.from}</p>
            {#if card.detail}<p class="detail">{card.detail}</p>{/if}
            {#if card.revision}<p class="revision"><span>Original revision</span><code>{card.revision}</code></p>{/if}
            <div class="actions">
              {#if card.conversation}<button class="link" onclick={card.conversation}>Full conversation{@render icon("go", 17)}</button>{/if}
              <button class="primary" disabled={card.decision && held} onclick={card.go}>{card.action}{@render icon("go", 17)}</button>
            </div>
          </article>
        {:else}
          <p class="empty" role="status">{held ? "Waiting to confirm the open decisions." : loading ? "Loading…" : "No open decisions or waiting threads."}</p>
        {/each}
      {/if}
    </div>
  </div>
</div>

<style>
  .page { height: 100%; padding: 0; overflow: auto; container: timeline / inline-size; }
  .column { max-width: 802px; margin: auto; padding: 28px 16px 40px; overflow-wrap: anywhere; }
  h1 { font-size: 2em; line-height: 1.4; margin: 0 0 14px; letter-spacing: -0.02em; }
  h2 { font-size: 0.8em; letter-spacing: 0.1em; text-transform: uppercase; color: var(--accent); margin: 26px 0 8px; }
  h3 { font-size: 1.12em; line-height: 1.5; margin: 2px 0 0; font-weight: 650; }
  p { margin: 4px 0 0; }
  button { display: inline-flex; align-items: center; gap: 9px; min-height: 38px; }
  button:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
  svg { flex: none; fill: none; stroke: currentColor; stroke-width: 1.8; stroke-linecap: round; stroke-linejoin: round; }

  .tabs { display: flex; gap: 26px; border-bottom: 1px solid var(--border); }
  .tabs button { border: 0; border-radius: 0; background: none; padding: 0; min-height: 48px; color: var(--text); font-weight: 600; box-shadow: none; }
  .tabs [aria-selected="true"] { color: var(--accent); box-shadow: 0 2px var(--accent); }
  .count { min-width: 24px; padding: 1px 7px; border-radius: 8px; background: var(--sidebar); color: var(--accent); font-size: 0.86em; }

  ol { list-style: none; margin: 0; padding: 0; }
  li { display: flex; gap: 17px; }
  .mark { position: relative; flex: 0 0 35px; display: flex; justify-content: center; }
  .mark::before { content: ""; position: absolute; inset: 36px auto 0; border-left: 1px solid var(--border); }
  li:last-child .mark::before { display: none; }
  .mark :global(svg) { box-sizing: border-box; width: 35px; height: 35px; padding: 7px; border-radius: 50%; background: var(--sidebar); color: var(--accent); }
  .body { flex: 1; min-width: 0; padding: 4px 0 16px; }
  .line { display: flex; align-items: baseline; gap: 12px; justify-content: space-between; }
  .from { display: flex; align-items: center; gap: 9px; color: var(--accent); font-weight: 600; font-size: 0.94em; min-width: 0; }
  time, .time { flex: none; color: var(--muted); font-size: 0.86em; }
  .detail { white-space: pre-line; display: -webkit-box; line-clamp: 6; -webkit-line-clamp: 6; -webkit-box-orient: vertical; overflow: hidden; }
  .state, .by, .bounds, .empty { color: var(--muted); font-size: 0.9em; }
  .empty { padding: 28px 0; }
  .link { border: 0; background: none; padding: 0; color: var(--accent); font-weight: 600; font-size: 0.94em; }
  .link:hover { text-decoration: underline; }
  .more { margin: 8px 0 0 52px; }

  article { border: 1px solid var(--border); border-radius: 14px; background: var(--surface); padding: 20px 24px; margin-top: 18px; }
  article .line { align-items: center; }
  article h3 { font-size: 1.25em; margin-top: 10px; }
  article .detail { line-clamp: none; -webkit-line-clamp: none; display: block; margin-top: 8px; }
  .revision { margin-top: 14px; font-size: 0.9em; }
  .revision span { display: block; color: var(--muted); }
  .actions { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px 16px; margin-top: 16px; padding-top: 14px; border-top: 1px solid var(--border); }
  .actions .primary { margin-left: auto; }
  .notice { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px; margin-top: 16px; padding: 10px 14px; border: 1px solid var(--border); border-radius: 10px; background: var(--surface); }

  @container timeline (max-width: 620px) {
    button, .link { min-height: 44px; }
    .column { padding-top: 16px; }
    h1 { font-size: 1.7em; }
    .tabs { gap: 16px; }
    li { gap: 9px; }
    article { padding: 16px; }
    .actions .primary { margin-left: 0; }
    .more { margin-left: 0; }
  }
</style>
