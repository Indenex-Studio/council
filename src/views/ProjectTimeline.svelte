<script lang="ts">
  import ChatIcon from "./chat/ChatIcon.svelte";
  import Attachments from "../lib/Attachments.svelte";
  import AttachButton from "../lib/AttachButton.svelte";
  import DeliveryStatus from "../lib/DeliveryStatus.svelte";
  import FileChips from "../lib/FileChips.svelte";
  import MessageImages from "../lib/MessageImages.svelte";
  import { imageInput } from "../lib/images.svelte";
  import { PAGE, Timeline } from "../lib/timeline.svelte";
  import { projectDraft } from "../lib/projectDrafts.svelte";
  import { onMount, tick, untrack } from "svelte";
  import { isSend } from "../lib/enter";
  import ToolRun from "../lib/ToolRun.svelte";
  import { projectBlocks } from "../lib/workerUpdates";
  import OutOfUsage from "./chat/OutOfUsage.svelte";
  import WorkerUpdates from "./chat/WorkerUpdates.svelte";
  import ReplyQuote from "./chat/ReplyQuote.svelte";
  import CopyButton from "../lib/CopyButton.svelte";
  import JumpNav from "../lib/JumpNav.svelte";
  import OlderMessages from "../lib/OlderMessages.svelte";
  import { historyOf, projectPlace } from "../lib/ui131/continuity";
  import { visitHere } from "../lib/ui131/continuity/visit";
  import MicButton from "../lib/MicButton.svelte";
  import { dictationTarget, joinText } from "../lib/voice.svelte";
  import { app } from "../lib/state.svelte";
  import { chat } from "../lib/chat.svelte";
  import { projects, statusInfo } from "../lib/projects.svelte";
  import { assistant as council } from "../lib/assistant.svelte";
  import { api, onEvent, type Item, type Project, type ProjectInput, type SentFile } from "../lib/api.svelte";
  import BackendMark from "../lib/BackendMark.svelte";
  import Markdown from "../lib/Markdown.svelte";
  import ThreadText from "../lib/ThreadText.svelte";
  import SharedMedia from "../lib/SharedMedia.svelte";
  import ChatDecisions from "./chat/ChatDecisions.svelte";
  import RoutingDialog from "../lib/RoutingDialog.svelte";
  import ChatIndex from "../lib/ChatIndex.svelte";
  import { covered, openLayer } from "../lib/layers";
  import { questionOptions } from "../lib/questions";
  import { parkMessage, saveMessage } from "../lib/knowledge";
  import { replyTime } from "../lib/replyTime";

  // `assistant`: the chat with the Council assistant, which has no workers, second seat or project pages.
  // `page`: what is open beside that chat.
  let { project, assistant = false, page }: { project: Project; assistant?: boolean; page?: string } = $props();
  const seatName = $derived(assistant ? "Assistant" : "Coordinator");
  // The parent keys this component by conversation, including all asynchronous actions.
  const timeline = new Timeline<import("../lib/api.svelte").ProjectChat>(untrack(() => project.id), false, () => scroller,
    untrack(() => JSON.stringify([project.coordinator_account_id, project.reviewer_account_id])));
  const visit = visitHere(projectPlace(timeline.id));
  const draft = projectDraft(timeline.id);
  const onDictation = draft.capture(joinText);
  onMount(() => timeline.start());
  // Keeps the time of day current: past midnight, yesterday's replies get their date.
  let now = $state(Date.now());
  const today = $derived(new Date(now).toDateString());
  onMount(() => {
    const timer = setInterval(() => (now = Date.now()), 30_000);
    return () => clearInterval(timer);
  });
  let showIndex = $state(false);
  let showSeats = $state(untrack(() => !project.coordinator_account_id));
  let indexButton: HTMLButtonElement;
  let seatsButton: HTMLButtonElement;
  let moreButton = $state<HTMLButtonElement>();
  let search = $state<HTMLDivElement>();
  let menu = $state<HTMLDivElement>();

  function closeIndex() {
    showIndex = false;
    indexButton.focus();
  }
  function openIndex() {
    showSeats = picking = menuOpen = false;
    showIndex = true;
    search?.querySelector("input")?.focus();
  }
  function dismissMenu(e: Event) {
    if (menuOpen && e.target instanceof Node && !menu?.contains(e.target)) menuOpen = false;
  }
  const items = $derived(timeline.view?.items ?? []);
  // The latest reply, if nothing of yours came after it: its plain-text choices become buttons.
  const lastReply = $derived.by(() => {
    for (let k = items.length - 1; k >= 0; k--) {
      if (items[k].kind === "user") return null;
      if (items[k].kind === "assistant") return items[k].id;
    }
    return null;
  });
  async function pickOption(opt: string) {
    const ok = await timeline.mutate(() => api.projectChatSend(project.id, opt));
    if (ok !== undefined) await timeline.refresh();
  }
  // Like scrollIntoView, but moves only this box. scrollIntoView also scrolls every
  // ancestor, which can push the header and composer out of the window.
  function scrollWithin(box: HTMLElement, el: HTMLElement, block: "start" | "center", behavior: ScrollBehavior) {
    const style = getComputedStyle(box);
    const before = parseFloat(style.scrollPaddingTop) || 0;
    const after = parseFloat(style.scrollPaddingBottom) || 0;
    const row = el.getBoundingClientRect();
    const spare = block === "center" ? (box.clientHeight - before - after - row.height) / 2 : 0;
    const top = row.top - box.getBoundingClientRect().top - box.clientTop - before - spare;
    box.scrollTo({ top: box.scrollTop + top, behavior });
  }
  async function jumpTo(id: string) {
    if (c?.has_older && !c.items.some(i => i.id === id)) {
      await timeline.older(true);
      await tick();
    }
    if (!timeline.active || !scroller) return;
    scroller.dispatchEvent(new Event("unpin"));
    const batch = containing(id);
    if (batch) {
      openUpdates[batch.id] = true;
      await tick();
      if (!timeline.active) return;
    }
    const el = scroller.querySelector<HTMLElement>(`[data-item="${CSS.escape(id)}"]`);
    if (!el) return;
    if (batch && el.parentElement) {
      // A notice can be taller than the disclosure on a phone. Expose the
      // timestamp and link, then bring the list into the chat viewport.
      const list = el.parentElement;
      if (scroller.clientHeight < list.clientHeight) {
        closeIndex();
        await tick();
        if (!timeline.active || !el.isConnected) return;
      }
      scrollWithin(list, el, el.offsetHeight > list.clientHeight ? "start" : "center", "instant");
      scrollWithin(scroller, list, "center", "instant");
    } else scrollWithin(scroller, el, "center", "smooth");
    el.classList.add("flash");
    setTimeout(() => el.classList.remove("flash"), 2200);
  }
  // Mobile browsers can shrink only the visual viewport for a soft keyboard.
  // Reserve just the obscured part. A resized layout already accounts for it.
  function fitKeyboard(node: HTMLElement) {
    const viewport = window.visualViewport;
    if (!viewport) return;
    const fit = () => {
      const inset = viewport.scale === 1
        ? Math.max(0, window.innerHeight - viewport.height - viewport.offsetTop) : 0;
      node.style.marginBottom = inset + "px";
    };
    fit();
    viewport.addEventListener("resize", fit);
    viewport.addEventListener("scroll", fit);
    return { destroy() {
      viewport.removeEventListener("resize", fit);
      viewport.removeEventListener("scroll", fit);
    } };
  }

  /** The assistant can be open beside another page or chat. Each gets its shortcuts while the focus is on its side. */
  function hasKeys(): boolean {
    const side = (el: Element | null | undefined) => el?.closest(".pane .chat") ?? null;
    return side(document.activeElement) === side(scroller);
  }
  function onWinKey(e: KeyboardEvent) {
    if ((e.ctrlKey || e.metaKey) && !e.shiftKey && e.key.toLowerCase() === "f" && !covered(scroller) && hasKeys()) {
      e.preventDefault();
      openIndex();
    }
  }
  // The index registers itself. As layers, these close before the shell leaves Focus or a rail.
  const inSelect = (e: KeyboardEvent) => e.key === "Escape" && e.target instanceof Element && !!e.target.closest("select");
  $effect(() => {
    if (showSeats) return openLayer({ close: () => (showSeats = false), opener: seatsButton, within: seatsButton, leave: inSelect });
  });
  $effect(() => {
    if (draft.reply) return openLayer({ close: cancelReply, opener: composer, within: composer });
  });
  $effect(() => {
    if (menuOpen) return openLayer({ close: () => (menuOpen = false), opener: moreButton, within: moreButton });
  });
  $effect(() => {
    if (picking && timeline.canAct) return openLayer({ close: () => (picking = false), opener: moreButton, within: moreButton });
  });
  function day(item?: Item) {
    return item?.created_at ? new Date(item.created_at).toDateString() : "";
  }
  let scroller: HTMLElement | undefined = $state();
  let expanded = $state<Record<string, boolean>>({});
  let picking = $state(false);
  let issues = $state<import("../lib/api.svelte").Issue[] | null>(null);
  let issueSearch = $state("");
  async function loadIssues() {
    issues = null;
    const r = await projects.run(() => api.githubIssues(project.id, issueSearch || null));
    issues = (r ?? []).filter((i) => !i.labels.some((l) => l.toLowerCase() === "claimed"));
  }
  async function pick(n: number) {
    picking = false;
    await timeline.mutate(() => api.fromIssue(project.id, n, ""));
    await timeline.refresh();
  }

  const c = $derived(timeline.view);
  let changingSeat = $state(false);
  const coordinator = $derived(!changingSeat && project.coordinator_account_id && c?.coordinator?.account_id === project.coordinator_account_id ? c.coordinator : null);
  const busy = (s?: string) => !!s && ["starting", "working", "waiting_for_you"].includes(s);
  const outOfUsage = $derived(coordinator && !busy(coordinator.status) && c?.out_of_usage && (c.out_of_usage.until ?? Infinity) > now ? c.out_of_usage : null);
  // Any account that runs out or has usage again can change that.
  const limited = $derived(Object.values(chat.limits).filter(l => l.limited || (l.used_pct ?? 0) >= 100).map(l => l.account_id + l.resets_at).sort().join());
  let seenLimits = untrack(() => limited);
  $effect(() => {
    if (limited === seenLimits) return;
    seenLimits = limited;
    untrack(() => void timeline.refresh());
  });
  // So can pausing the project, and resuming it.
  onMount(() => {
    const off = onEvent("projects-changed", () => { if (outOfUsage) void timeline.refresh(); });
    return () => void off.then(f => f());
  });
  const reviewer = $derived(!changingSeat && project.reviewer_account_id && c?.reviewer?.account_id === project.reviewer_account_id ? c.reviewer : null);
  const currentSeat = (id: string) => coordinator?.id === id || reviewer?.id === id;
  // Read pending scroll input before removing a live seat can shorten the
  // scroll range. The derived count stays constant across text deltas.
  const liveCount = $derived([coordinator, reviewer].filter(th => th && timeline.live[th.id]).length);
  let previousLive = 0;
  $effect.pre(() => {
    if (liveCount < previousLive) scroller?.dispatchEvent(new Event("before-final"));
    previousLive = liveCount;
  });

  const coordinatorId = $derived(c?.coordinator?.id);
  const reviewerId = $derived(c?.reviewer?.id);
  const seatIds = $derived([coordinatorId, reviewerId].filter((x): x is string => !!x));
  const hasOlder = $derived(c?.has_older);
  const group = projectBlocks();
  const blocks = $derived(group(items, coordinatorId));
  const openUpdates = $state<Record<string, boolean>>({});
  const containing = (id: string) => blocks.find(b => b.updates?.some(u => u.item.id === id));

  // An Index destination may arrive in an older page. Reveal its row before
  // JumpNav measures it, then position it within the disclosure's own list.
  // The same goes for a notice the reader was at when they left.
  let destination = visit.opensAt ?? null;
  $effect.pre(() => {
    if (!destination) return;
    const id = destination;
    const batch = containing(id);
    if (!batch) {
      if (items.some(i => i.id === id) || (timeline.verified && !hasOlder)) destination = null;
      return;
    }
    destination = null;
    openUpdates[batch.id] = true;
    void tick().then(() => {
      const row = scroller?.querySelector<HTMLElement>(`li[data-item="${CSS.escape(id)}"]`);
      const list = row?.parentElement;
      if (timeline.active && list && row) list.scrollTop += row.getBoundingClientRect().top - list.getBoundingClientRect().top;
    });
  });

  // A full tail of push notes can displace its own context and stop the
  // count at PAGE. Extend that first window once via normal history paging.
  // Any further backfill waits until the reader scrolls up (OlderMessages).
  let extended = false;
  $effect.pre(() => {
    if (extended || destination || !timeline.verified || timeline.loading || timeline.error || !hasOlder || items.length < PAGE) return;
    if (items.filter(i => i.kind !== "approval" || i.status !== "open").length > PAGE) return;
    const first = blocks.find(b => b.item?.kind !== "approval");
    if (!first?.updates || first.updates.length < PAGE / 2) return;
    extended = true;
    untrack(() => void timeline.older());
  });
  let searchItems = $state.raw<Item[] | null>(null);
  $effect(() => {
    if (!showIndex || !hasOlder) return;
    void items; // Refresh search on history changes, never on activity alone.
    let active = true;
    void api.projectChat(project.id).then(full => {
      if (active) searchItems = full.items;
    }).catch(e => { if (active) timeline.error = String(e); });
    return () => { active = false; searchItems = null; };
  });
  const openDecisions = $derived(timeline.canAct ? (c?.decisions ?? []).filter(d => !d.answer && !projects.decisionsClosed.has(d.id) && d.project_id === project.id && (!d.thread_id || currentSeat(d.thread_id) || !seatIds.includes(d.thread_id))) : []);
  let answering = $state<Record<string, boolean>>({});
  async function answerPermission(item: Item, allow: boolean) {
    if (answering[item.id] || !timeline.canApprove(item) || !currentSeat(item.thread_id)) return;
    answering[item.id] = true;
    try {
      await timeline.mutate(() => api.threadAnswer(item.thread_id, item.id, allow));
    } finally {
      delete answering[item.id];
    }
  }

  // Built from a fresh copy of the project, so a stale one in memory never undoes other changes.
  function input(p: Project, over: Partial<ProjectInput>): ProjectInput {
    return {
      name: p.name, short: p.short, instructions: p.instructions, repo_path: p.repo_path, base_branch: p.base_branch, github_repo: p.github_repo,
      coordinator_backend: p.coordinator_backend, coordinator_account_id: p.coordinator_account_id, default_worker_accounts: p.default_worker_accounts,
      worker_tools: p.worker_tools, coordinator_prompt: p.coordinator_prompt, coordinator_rules: p.coordinator_rules, reviewer_account_id: p.reviewer_account_id, both_reply: p.both_reply, board: p.board, ...over,
    };
  }
  async function saveSeat(over: Partial<ProjectInput>) {
    await timeline.mutate(async () => {
      if (changingSeat) return;
      changingSeat = true;
      try {
        const fresh = await api.projectGet(project.id);
        if (!timeline.canAct) return;
        await api.projectUpdate(project.id, input(fresh, over));
        await (assistant ? council.load() : projects.load());
        await timeline.refresh();
      } finally { changingSeat = false; }
    });
  }
  async function send() {
    if (!timeline.active || !canCompose) return;
    const sent = await projects.run(() => draft.send((text, images, sendId, replyTo, ...files) =>
      page ? api.projectChatSend(timeline.id, text, images, [project.coordinator_account_id!, project.reviewer_account_id, !!project.both_reply], sendId, replyTo, files[0], page)
        : api.projectChatSend(timeline.id, text, images, [project.coordinator_account_id!, project.reviewer_account_id, !!project.both_reply], sendId, replyTo, ...files)));
    if (sent) {
      if (!draft.text) scroller?.dispatchEvent(new Event("sent"));
      await timeline.refresh();
    }
  }
  let composer = $state<HTMLTextAreaElement>();
  function replyTo(i: Item) {
    draft.reply = { id: i.id, from: i.kind === "user" ? i.label : seatOf(i).name, text: i.text || (i.data?.files ?? []).map((f: SentFile) => f.name).join(", ") };
    composer?.focus();
  }
  function cancelReply() {
    draft.reply = null;
    composer?.focus();
  }
  function onKey(e: KeyboardEvent) {
    if (isSend(e)) {
      e.preventDefault();
      void send();
    }
  }
  const sharedLine = (i: Item) => `${i.label} shared ${i.data?.kind === "concept" ? "concept art" : i.data?.kind === "final" ? "the final result" : "a progress update"}${i.data?.worker ? ` from T${i.data.worker}` : ""}`;
  let savedItems = $state<Record<string, boolean>>({});
  let parkedItems = $state<Record<string, boolean>>({});
  async function parkItem(i: Item) {
    const ok = await timeline.mutate(() => parkMessage(project.id, i.text, { kind: "thread", id: i.thread_id, item: i.id }));
    if (ok !== undefined) parkedItems[i.id] = true;
  }
  async function saveItem(i: Item) {
    const ok = await timeline.mutate(() => saveMessage(project.id, i.text, "note", "thread", i.thread_id));
    if (ok !== undefined) savedItems[i.id] = true;
  }
  function seatOf(i: Pick<Item, "thread_id">): { name: string; account?: string; kind: "claude" | "codex" } {
    const isRev = c?.reviewer?.id === i.thread_id;
    const acct = app.accounts.find(a => a.id === (isRev ? c?.reviewer : c?.coordinator)?.account_id);
    const th = isRev ? c?.reviewer : c?.coordinator;
    return { name: isRev ? "Reviewer" : seatName, account: acct?.name, kind: (th?.backend ?? acct?.kind ?? "claude") as "claude" | "codex" };
  }
  const SETUP = "Please walk me through setting up Council for this project: check what's configured, explain what's missing or worth changing, and propose the changes one topic at a time.";
  // The setup prompt is offered until it's been used once or dismissed (remembered per project).
  const setupKey = $derived(`council.setupDone.${project.id}`);
  let setupDone = $state(false);
  $effect(() => {
    try {
      setupDone = localStorage.getItem(setupKey) === "1";
    } catch {
      setupDone = false;
    }
  });
  function dismissSetup() {
    if (!timeline.canAct) return;
    setupDone = true;
    try {
      localStorage.setItem(setupKey, "1");
    } catch {
      /* private window */
    }
  }
  let menuOpen = $state(false);
  async function setupWalkthrough() {
    if (!timeline.canAct) return;
    menuOpen = false;
    dismissSetup();
    const ok = await timeline.mutate(() => api.projectChatSend(project.id, SETUP));
    // A new project has no coordinator thread yet: load the one this just started, so its reply shows.
    if (ok !== undefined) await timeline.refresh();
  }
  async function openGroup() {
    const id = await timeline.mutate(() => api.projectGroupStart(project.id));
    if (!id || !timeline.active) return;
    void projects.loadGroupChats(project.id);
    app.view = { kind: "project", id: project.id, section: "group", chat: id };
  }
  // Not `timeline.canAct`: that is off while the history is read again, which a working coordinator causes with
  // every permission request. A message needs no history. Council checks its recipients, and a refused one stays here.
  const canCompose = $derived(!!project.coordinator_account_id && !changingSeat);
  const scope = $derived(JSON.stringify([project.coordinator_account_id, project.reviewer_account_id, project.both_reply]));
</script>

<svelte:window onkeydown={onWinKey} onfocusin={dismissMenu} />

{#snippet replyButton(item?: Item)}
  <button class="ghost reply" onclick={() => item && replyTo(item)} disabled={!item || !project.coordinator_account_id} title="Reply to this message">
    <ChatIcon name="reply" size={17} />
    <span class="sr">Reply</span>
  </button>
{/snippet}

{#snippet replyHeader(thread_id: string, item?: Item)}
  {@const seat = seatOf({ thread_id })}
  {@const at = item && replyTime(item.created_at, today)}
  <div class="who row">
    <BackendMark kind={seat.kind} size={23} />
    <b>{seat.name}</b>
    {#if seat.account}<span class="account muted" title={seat.account}>{seat.account}</span>{/if}
    {#if at}<time class="small muted" datetime={at.iso} title={at.full}>{at.short}</time>{/if}
    <div class="actions row">
      {@render replyButton(item)}
      <CopyButton text={item?.text ?? ""} />
      {#if !assistant}
      <button class="ghost" onclick={() => item && saveItem(item)} disabled={!timeline.canAct || !item || savedItems[item.id]} title="Save this reply to Knowledge">
        <ChatIcon name={item && savedItems[item.id] ? "check" : "save"} size={17} />
        <span class="sr">{item && savedItems[item.id] ? "Saved" : "Save to Knowledge"}</span>
      </button>
      <button class="ghost" onclick={() => item && parkItem(item)} disabled={!timeline.canAct || !item || parkedItems[item.id]} title="Put this on the parking lot">
        <ChatIcon name={item && parkedItems[item.id] ? "check" : "park"} size={17} />
        <span class="sr">{item && parkedItems[item.id] ? "Parked" : "Park"}</span>
      </button>
      {/if}
    </div>
  </div>
{/snippet}

<div class="chat" use:fitKeyboard use:imageInput={{ draft, enabled: canCompose, scope }}>
  <header class="row">
    <div class="grow head">
      <h1 title={project.name}>{project.name}</h1>
      {#if assistant}<span class="small muted sub" title="It reads every project, builds in their pages, and asks their coordinators.">All projects</span>
      {:else}<span class="small muted sub" title="The coordinator plans the work and runs workers.">Project chat</span>{/if}
    </div>
    <button class="ghost index" bind:this={indexButton} aria-label="Index" aria-expanded={showIndex} title="Search this chat (Ctrl+F)"
      onclick={() => showIndex ? closeIndex() : openIndex()}>
      <ChatIcon name="index" /><span>Index</span>
    </button>
    <button class="ghost seats-toggle" bind:this={seatsButton} aria-label="Seats" aria-expanded={showSeats}
      title="Accounts, models and seat controls" onclick={() => { showIndex = picking = false; showSeats = !showSeats; }}>
      <ChatIcon name="seats" /><span>Seats</span><span class="chevron"><ChatIcon name={showSeats ? "up" : "down"} size={14} /></span>
    </button>
    {#if !assistant}
    <button class="new" onclick={() => (app.view = { kind: "project", id: project.id, section: "new_thread" })}>
      <ChatIcon name="plus" />New thread
    </button>
    <div class="menu-wrap" bind:this={menu}>
      <button bind:this={moreButton} class="ghost more" onclick={() => (menuOpen = !menuOpen)} aria-expanded={menuOpen} aria-label="More" title="More">
        <ChatIcon name="more" size={20} />
      </button>
      {#if menuOpen}
        <button class="ghost scrim" tabindex="-1" aria-label="Close menu" onclick={() => { menuOpen = false; moreButton?.focus(); }}></button>
        <div class="menu card">
          <strong>{project.name}</strong>
          <button class="ghost narrow-new" onclick={() => (app.view = { kind: "project", id: project.id, section: "new_thread" })}>New thread</button>
          <button class="ghost" onclick={openGroup} disabled={!timeline.canAct || !project.coordinator_account_id || !project.reviewer_account_id}
            title={project.reviewer_account_id ? "Let the coordinator and second seat discuss this chat" : "Pick a second seat first"}>Group chat</button>
          {#if app.settings?.github_enabled && project.github_repo}
            <button class="ghost" onclick={() => { menuOpen = showIndex = showSeats = false; picking = true; void loadIssues(); }}
              disabled={!timeline.canAct || !project.coordinator_account_id}>Start from a GitHub issue…</button>
          {/if}
          <button class="ghost" onclick={setupWalkthrough} disabled={!timeline.canAct || !project.coordinator_account_id}>Set up with the coordinator</button>
          <button class="ghost" onclick={() => { menuOpen = false; app.view = { kind: "project", id: project.id, section: "settings" }; }}>Project settings</button>
        </div>
      {/if}
    </div>
    {/if}
  </header>

  <div class="seats card" hidden={!showSeats}>
    <span class="seat row">
      <b>{seatName}</b>
      <select disabled={!timeline.canAct || changingSeat} value={project.coordinator_account_id ?? ""} onchange={(e) => saveSeat({ coordinator_account_id: e.currentTarget.value || null })} aria-label="{seatName} account">
        <option value="">pick an account…</option>
        {#each app.accounts as a (a.id)}<option value={a.id}>{a.name}{#if a.name.toLowerCase() !== a.kind} ({a.kind === "claude" ? "Claude" : "Codex"}){/if}</option>{/each}
      </select>
      {#if coordinator}<span class="status row"><span class="dot {statusInfo[coordinator.status]?.dot}"></span>{statusInfo[coordinator.status]?.label ?? coordinator.status}</span>{/if}
      {#if coordinator}<button class="interrupt" disabled={!timeline.canAct || !busy(coordinator.status)} onclick={() => timeline.mutate(() => api.seatInterrupt(project.id, "coordinator", coordinator!))}>Interrupt</button>{/if}
      {#if coordinator}<button disabled={!timeline.canAct || !c?.coordinator_running} onclick={() => timeline.mutate(() => api.seatStop(project.id, "coordinator", coordinator!))}>Stop</button>{/if}
    </span>
    {#if !assistant}
    <span class="seat row">
      <b>Second seat</b>
      <select disabled={!timeline.canAct || changingSeat} value={project.reviewer_account_id ?? ""} onchange={(e) => saveSeat({ reviewer_account_id: e.currentTarget.value || null })} aria-label="Second seat account">
        <option value="">none</option>
        {#each app.accounts.filter((a) => a.id !== project.coordinator_account_id || a.id === project.reviewer_account_id) as a (a.id)}<option value={a.id}>{a.name}{#if a.name.toLowerCase() !== a.kind} ({a.kind === "claude" ? "Claude" : "Codex"}){/if}</option>{/each}
      </select>
      {#if project.reviewer_account_id}
        {#if reviewer}<span class="status row"><span class="dot {statusInfo[reviewer.status]?.dot}"></span>{statusInfo[reviewer.status]?.label ?? reviewer.status}</span>{/if}
        {#if reviewer}<button disabled={!timeline.canAct || !c?.reviewer_running} onclick={() => timeline.mutate(() => api.seatStop(project.id, "reviewer", reviewer!))}>Stop</button>{/if}
      {/if}
    </span>
    {/if}
    <div class="seat-options row">
      {#if project.reviewer_account_id}
        <label class="row"><input disabled={!timeline.canAct || changingSeat} type="checkbox" checked={project.both_reply} onchange={(e) => saveSeat({ both_reply: e.currentTarget.checked })} /> Both reply</label>
      {/if}
      <RoutingDialog projectId={project.id} targets={[...(coordinator ? [coordinator] : []), ...(reviewer ? [reviewer] : [])]} disabled={!timeline.canAct} label="Seat models" />
    </div>
    {#each ["coordinator", "reviewer"] as role}
      {@const kind = role === "coordinator" ? "coordinator" : "reviewer"}
      {@const seat = c?.[kind]}
      {@const running = kind === "coordinator" ? c?.coordinator_running : c?.reviewer_running}
      {#if timeline.canAct && !changingSeat && running && seat?.account_id && seat.generation !== undefined && !currentSeat(seat.id)}
        {#key JSON.stringify([seat.id, seat.account_id, seat.generation])}
          <span class="seat row">
            Previous {kind} · {app.accounts.find(a => a.id === seat.account_id)?.name ?? seat.account_id}
            <button class="ghost" onclick={() => timeline.mutate(() => api.seatStop(project.id, kind, seat))}>Stop</button>
          </span>
        {/key}
      {/if}
    {/each}
  </div>
  {#if showIndex}
    <div class="search" bind:this={search}>
      <ChatIndex projectId={project.id} items={searchItems ?? items} {seatIds} {coordinatorId} onJump={jumpTo} onClose={closeIndex} />
    </div>
  {/if}

  {#if picking && timeline.canAct}
    <div class="card picker">
      <div class="row"><input type="text" class="grow" placeholder="Search issues (GitHub search syntax)" bind:value={issueSearch} onkeydown={(e) => e.key === "Enter" && loadIssues()} aria-label="Search issues" /><button onclick={loadIssues}>Search</button><button class="ghost" aria-label="Close issue search" onclick={() => (picking = false)}>×</button></div>
      <div class="small muted">Open, unclaimed issues in {project.github_repo}. Picking one hands it to the coordinator.</div>
      <div class="ilist">
        {#if issues === null}<span class="small muted">Loading…</span>{/if}
        {#each issues ?? [] as i (i.number)}
          <button disabled={!timeline.canAct} class="ghost irow row" onclick={() => pick(i.number)}><span class="muted">#{i.number}</span><span class="grow">{i.title}</span><span class="small muted labels">{i.labels.join(", ")}</span></button>
        {/each}
      </div>
    </div>
  {/if}

  <div class="scroll" role="region" aria-label="Conversation" data-pictures bind:this={scroller}>
    {#if !assistant && timeline.canAct && !setupDone && project.coordinator_account_id && (c?.items.length ?? 0) > 0}
      <div class="setup-tip row small">
        <span class="grow">New project? The coordinator can check your accounts, GitHub, tools and project switches and walk you through them (you approve every change).</span>
        <button onclick={setupWalkthrough}>Set up</button>
        <button class="ghost" onclick={dismissSetup} aria-label="Dismiss" title="Don't show again">×</button>
      </div>
    {/if}
    {#if timeline.error}
      <div class="error-box load-error" role="alert">
        <div>{timeline.error}</div>
        <button disabled={timeline.loading} onclick={() => timeline.refresh()}>Retry</button>
      </div>
    {/if}
    {#if c?.has_older}
      <OlderMessages {scroller} loading={timeline.loading} error={timeline.error} load={() => void timeline.older()} />
    {/if}
    {#if !c}
      {#if !timeline.error}<div class="muted">Loading…</div>{/if}
    {:else if c.items.length === 0}
      <div class="empty muted">
        {#if assistant}
          {#if !project.coordinator_account_id}Pick the assistant's account in Seats, then ask it about any of your projects.
          {:else}Ask about any project, also while its coordinator is busy: what is going on, what is waiting for you, or why something has no answer yet.
            <div class="small">It builds cards, design docs, parked ideas and Knowledge for you, asks a project's coordinator for anything in code, reminds you of things, and remembers how you like to work.</div>{/if}
        {:else if !project.coordinator_account_id}Pick the coordinator's account in Seats, then tell it what you want done.{:else}Tell the coordinator what you want done. It will split the work into threads and start workers.
          <div><button disabled={!timeline.canAct} class="primary setup" onclick={setupWalkthrough}>Set up with the coordinator</button></div>
          <div class="small">New here? The coordinator checks your accounts, GitHub, tools and project switches, and walks you through them. You approve every change.</div>{/if}
        {#if project.reviewer_account_id}<br /><span class="small">Mention <code>@reviewer</code> to ask the second seat{project.both_reply ? " (both reply to every message now)" : ""}.</span>{/if}
      </div>
    {/if}
    {#each blocks as b, bi (b.id)}
      {@const first = b.item ?? b.tools[0]}
      {@const previous = blocks[bi - 1]}
      {#if day(first) && day(first) !== day(previous?.item ?? previous?.tools?.at(-1))}
        <div class="day muted small">{day(first) === today ? "Today" : new Date(first.created_at).toLocaleDateString(undefined, { dateStyle: "medium" })}</div>
      {/if}
      {#if b.updates}
        <WorkerUpdates updates={b.updates} projectId={project.id} {today} bind:open={openUpdates[b.id]} />
      {:else if b.tools}
        <ToolRun tools={b.tools} active={bi === blocks.length - 1 && !!((coordinator && c?.coordinator_running) || (reviewer && c?.reviewer_running))} />
      {:else}
      {@const i = b.item}
      {#if i.kind === "user"}
        <div class="user" data-item={i.id}>
          <div class="who row">
            <b class="grow">{i.label}</b>
            {@render replyButton(i)}
            <CopyButton text={i.text} />
          </div>
          {#if i.data?.reply_to}<ReplyQuote reply={i.data.reply_to} onOpen={jumpTo} />{/if}
          <DeliveryStatus item={i} />
          <MessageImages ids={i.data?.images} />
          <FileChips files={i.data?.files} />
          {#if i.text.trim()}<Markdown text={i.text} projectId={project.id} />{/if}
        </div>
      {:else if i.kind === "assistant"}
        <div class="assistant" data-item={i.id} data-seat={i.thread_id}>
          {@render replyHeader(i.thread_id, i)}
          <Markdown text={i.text} projectId={project.id} />
          {#if i.id === lastReply && currentSeat(i.thread_id)}
            {@const opts = questionOptions(i.text)}
            {#if opts.length}<div class="picks">{#each opts as o (o)}<button disabled={!timeline.canAct} class="pick" onclick={() => pickOption(o)}>{o}</button>{/each}<span class="small muted">or type your own answer below</span></div>{/if}
          {/if}
        </div>
      {:else if i.kind === "image"}
        <div class="card shared" data-item={i.id}>
          <div class="small muted"><ThreadText text={sharedLine(i)} projectId={project.id} /></div>
          <SharedMedia id={String(i.data?.visual)} before={i.data?.before ?? null} mime={i.data?.mime ?? null} caption={i.text} size={420} />
          {#if i.text}<div class="small"><ThreadText text={i.text} projectId={project.id} /></div>{/if}
        </div>
      {:else if i.kind === "note"}
        <div class="note small muted" data-item={i.id}><ThreadText text={i.text.replace(/^\[Council\]\s*/, "")} projectId={project.id} /></div>
      {:else if i.kind === "tool"}
        <button class="ghost tool small row" onclick={() => (expanded[i.id] = !expanded[i.id])}>
          <span class="mono ell grow">{i.label === "mcp" ? "⚙ " : "$ "}{i.text}</span><span class="muted">{i.status === "running" ? "…" : i.status === "error" ? "failed" : ""}</span>
        </button>
        {#if expanded[i.id]}<pre class="io">{JSON.stringify(i.data?.input ?? {}, null, 2)}{i.data?.output ? `\n\n${i.data.output}` : ""}</pre>{/if}
      {:else if i.kind === "approval" && timeline.canAct}
        <div class="card appr" data-item={i.id}>
          <strong class="row"><ChatIcon name="shield" />{i.status === "open" ? "Permission required" : "Permission request"}</strong>
          <div>The {c?.reviewer?.id === i.thread_id ? "reviewer" : seatName.toLowerCase()} requested an action outside its permissions.</div>
          <pre>{i.text}</pre>
          {#if timeline.canApprove(i) && currentSeat(i.thread_id)}
            <div class="row">
              <button class="primary" disabled={answering[i.id]} onclick={() => answerPermission(i, true)}><ChatIcon name="check" size={16} />Approve</button>
              <button disabled={answering[i.id]} onclick={() => answerPermission(i, false)}>Deny</button>
            </div>
          {:else}<span class="small muted">{i.status}</span>{/if}
        </div>
      {:else if i.kind === "error"}
        <div class="error-box small"><ThreadText text={i.text} projectId={project.id} /></div>
      {:else if i.kind === "system"}
        <div class="note small muted"><ThreadText text={i.text} projectId={project.id} /></div>
      {/if}
      {/if}
    {/each}
    {#each [coordinator, reviewer] as th, k (k)}
      {#if th && timeline.live[th.id]}
        <div class="assistant live" data-seat={th.id}>
          {@render replyHeader(th.id)}
          <Markdown streaming text={timeline.live[th.id]} projectId={project.id} />
        </div>
      {:else if th && th.status === "working"}
        <div class="small muted working"><span class="dot work"></span> {th.kind === "reviewer" ? "Reviewer" : seatName}: {th.last_activity ?? "thinking…"}</div>
      {/if}
    {/each}
    {#if c}<JumpNav {scroller} {visit} rows={items} history={() => historyOf(timeline.loading, timeline.verified, hasOlder)} reveal={() => void timeline.older(true)} />{/if}
  </div>

  {#if outOfUsage}<OutOfUsage {assistant} projectId={project.id} until={outOfUsage.until} paused={!!outOfUsage.paused} {now} />{/if}
  {#if openDecisions.length}
    <ChatDecisions decisions={openDecisions} canAnswer={() => timeline.canAct} />
  {/if}
  {#if projects.error}<div class="error-box small failure" role="alert">{projects.error}</div>{/if}

  <div class="composer card">
    {#if draft.reply}<ReplyQuote reply={draft.reply} onOpen={jumpTo} onCancel={cancelReply} />{/if}
    <Attachments {draft} />
    <textarea rows="2" bind:this={composer} use:dictationTarget={onDictation} bind:value={draft.text} onkeydown={onKey}
      placeholder={assistant ? (project.coordinator_account_id ? "Ask about any project…" : "Pick an account in Seats first") : project.coordinator_account_id ? "What should get done? (drop images or text files too)" : "Pick a coordinator in Seats first"}
      aria-label="Message" data-keep-focus="composer" disabled={!project.coordinator_account_id}></textarea>
    <div class="controls row">
      <AttachButton {draft} disabled={!canCompose} />
      <MicButton onText={onDictation} disabled={!project.coordinator_account_id} />
      {#if project.reviewer_account_id}<span class="mention muted" title="Mention @reviewer to ask the second seat">@reviewer</span>{/if}
      <span class="grow small muted hint">Enter to send · Shift+Enter for a new line</span>
      <button class="primary" aria-label="Send" onclick={send} disabled={!canCompose || (!draft.text.trim() && !draft.attached) || draft.sending || draft.blocked}><span>Send</span> <ChatIcon name="send" /></button>
    </div>
  </div>
</div>

<style>
  /* The shell can change width without changing the chat's key. Keep all rows
     direct children of .scroll for JumpNav, history anchoring and live replies. */
  .chat {
    container: project-chat / size;
    --measure: min(770px, 100% - 2 * clamp(10px, 4cqw, 32px));
    display: flex;
    flex-direction: column;
    align-items: center;
    height: 100%;
    min-height: 0;
    min-width: 0;
    padding-bottom: max(10px, env(safe-area-inset-bottom));
    overflow-wrap: anywhere;
    overflow: auto;
  }
  .chat :where(button, select, input) { min-width: 0; border-radius: 9px; }
  .chat button { display: inline-flex; justify-content: center; align-items: center; gap: 6px; min-height: 36px; }
  .scroll > :global(.older) { min-height: 36px; }
  .chat button :global(svg) { flex: none; }
  .chat :global(:focus-visible) { outline: 2px solid var(--accent); outline-offset: -2px; }
  .sr { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); white-space: nowrap; }
  header {
    width: 100%;
    padding: 10px max(10px, (100% - var(--measure)) / 2);
    min-height: 68px;
    flex: none;
    border-bottom: 1px solid var(--border);
    font-weight: 560;
  }
  :global(.show-right) ~ .chat header { padding-right: max(48px, (100% - var(--measure)) / 2); }
  .head { display: flex; align-items: center; gap: 14px; }
  h1 { font-size: 21px; margin: 0; line-height: 1.35; font-weight: 650; white-space: nowrap; text-overflow: ellipsis; overflow: hidden; }
  .sub { border-left: 1px solid var(--border); padding-left: 14px; white-space: nowrap; }
  header button { flex: none; white-space: nowrap; padding-inline: 9px; }
  header button[aria-expanded="true"] { color: var(--accent); background: var(--selected); }
  .new { color: var(--accent); border-color: color-mix(in srgb, var(--accent) 26%, var(--border)); }
  .menu-wrap { position: relative; }
  .chat .scrim { position: fixed; inset: 0; padding: 0; background: transparent; border: 0; z-index: 3; }
  .menu { position: absolute; right: 0; top: calc(100% + 4px); z-index: 4; display: grid; gap: 3px; padding: 6px; width: min(265px, 85cqw); max-height: 75cqh; overflow: auto; box-shadow: 0 6px 18px #0002; }
  .menu strong { padding: 6px 10px; }
  .menu button { justify-content: start; white-space: normal; text-align: left; }
  .menu .narrow-new { display: none; }
  .seats, .search, .picker, .failure { flex: 0 1 auto; min-height: min(60px, 15cqh); width: var(--measure); margin-top: 10px; overflow: auto; max-height: 38%; }
  .seat, .seat-options { gap: 10px; flex-wrap: wrap; font-size: .95em; }
  .seat + .seat { margin-top: 8px; }
  .seat b { width: 8em; }
  .seat select { width: 26%; max-width: 100%; }
  .seat .status { font-size: .95em; color: var(--muted); gap: 6px; margin-right: auto; }
  .seat-options:not(:empty) { border-top: 1px solid var(--border); padding-top: 8px; margin-top: 10px; justify-content: space-between; }
  .seat-options input { accent-color: var(--accent); }
  .seat button:disabled { visibility: hidden; }
  .seat .interrupt { color: var(--accent); border-color: color-mix(in srgb, var(--accent) 42%, var(--border)); }
  .load-error { display: flex; gap: 12px; align-items: center; flex-wrap: wrap; padding: 16px; }
  .load-error > div { flex: 1 1 14em; }
  .search :global(.cindex) { max-height: 37cqh; }
  .search :global(.line) { flex: none; }
  .search :global(.who), .search :global(.cat) { max-width: 32%; overflow: hidden; text-overflow: ellipsis; }
  .setup-tip { padding: 8px 12px; background: var(--selected); border-radius: var(--radius); flex-wrap: wrap; }
  .picker { display: flex; flex-direction: column; gap: 8px; padding: 10px; }
  .ilist { overflow: auto; display: flex; flex-direction: column; }
  .irow { text-align: left; flex: none; }
  .irow .labels { max-width: 35%; }
  .scroll {
    /* Contain the hidden .sr labels. Otherwise they extend the shell to the full history's height. */
    position: relative;
    flex: 1 1 0;
    width: 100%;
    min-height: min(56px, 12cqh);
    display: flex;
    flex-direction: column;
    gap: 18px;
    overflow: auto;
    padding: 18px max(10px, (100% - var(--measure)) / 2) 8px;
    scroll-padding-block: 12px 52px;
    scrollbar-gutter: auto;
    scrollbar-width: thin;
    scrollbar-color: var(--border) transparent;
  }
  .day { display: flex; gap: 16px; align-items: center; }
  .day::before, .day::after { content: ""; height: 1px; background: var(--border); flex: 1; }
  .empty { padding: 24px 8px; text-align: center; }
  .empty .setup { margin: 14px 0 6px; }
  .user {
    align-self: flex-end;
    max-width: 80%;
    background: color-mix(in srgb, var(--accent) 10%, var(--bg));
    border-radius: 16px 16px 4px 16px;
    padding: 10px 18px 14px;
  }
  .user :global(.reply-quote) { margin-bottom: 8px; }
  .user .who { color: var(--accent); }
  .who { flex-wrap: wrap; margin-bottom: 6px; }
  .who .account { font-size: .94em; max-width: 38%; text-overflow: ellipsis; white-space: nowrap; overflow: hidden; }
  .who b { font-weight: 650; }
  .who time { white-space: nowrap; }
  .who :global(.copy), .who .reply, .actions button { padding: 4px 7px; color: var(--muted); font-size: 12px; min-height: 32px; }
  .actions { margin-left: auto; gap: 2px; }
  .live .actions { visibility: hidden; }
  .scroll :global(.md), textarea {
    font-size: var(--text-size, 16px);
    line-height: var(--text-leading, 1.75);
    font-weight: var(--text-weight, 550);
    letter-spacing: var(--letter-spacing, .02em);
    word-spacing: var(--word-spacing, .1em);
  }
  .scroll :global(.md) { max-width: none; }
  .scroll :global(.md p) { text-wrap: pretty; }
  .scroll :global(.md table) { display: block; overflow: auto; }
  .scroll :global(.md a) { text-underline-offset: 3px; }
  .chat :global(code), .chat :global(pre), .chat :global(.mono) {
    font-family: var(--mono);
    font-weight: 450;
    word-spacing: normal;
    letter-spacing: normal;
  }
  .scroll :global(.run .head) { flex-wrap: wrap; }
  .scroll :global(.run .sum) { flex: 0 1 auto; min-width: 0; }
  .scroll :global(.run .io), .io, .appr pre { white-space: pre-wrap; overflow: auto; max-height: 45cqh; }
  .shared { display: flex; flex-direction: column; align-items: flex-start; gap: 8px; padding: 10px 12px; }
  .note { border-left: 3px solid var(--border); padding: 2px 10px; }
  .tool { border: 1px solid var(--border); text-align: left; }
  .ell { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .io, .appr pre { margin: 0; background: var(--code-bg); padding: 9px 12px; border-radius: 7px; }
  .appr { display: grid; gap: 12px; border-radius: 14px; border-color: color-mix(in srgb, var(--accent) 50%, var(--border)); }
  .appr strong { color: var(--accent); }
  .appr pre { font-size: 1em; }
  .working { display: flex; gap: 6px; align-items: center; }
  .picks { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; margin-top: 12px; }
  .pick { border: 1px solid var(--accent); padding: 5px 12px; text-align: left; }
  /* A horizontal strip leaves the last actions unobstructed, even on a phone. */
  .scroll :global(.slot) { height: 38px; }
  .scroll :global(.slot .jump) { flex-direction: row; }
  .failure { min-height: 30px; max-height: 15%; }
  .composer {
    width: var(--measure);
    flex: none;
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 10px 14px;
    margin: 12px 0 6px;
    border-radius: 16px;
    border-color: color-mix(in srgb, var(--text) 18%, var(--border));
    box-shadow: 0 3px 12px #00000009;
  }
  .composer:focus-within { border-color: var(--accent); box-shadow: 0 0 0 2px var(--selected); }
  .composer textarea {
    background: transparent;
    border: 0;
    padding: 2px 5px;
    resize: vertical;
    min-height: 2em;
    max-height: 22cqh;
  }
  .composer :global(.pending) { max-height: min(88px, 17cqh); overflow: auto; padding: 7px; }
  .composer :global(.mic-wrap .err) { right: auto; left: -44px; max-width: min(18rem, 78cqw); }
  .composer textarea:focus-visible { outline: none; }
  .controls :global(.attach) { font-size: 18px; font-variant-emoji: text; }
  .controls :global(.mic svg) { width: 20px; height: 20px; }
  .controls { gap: 8px; flex-wrap: wrap; }
  .controls button { margin-left: auto; font-weight: 620; min-height: 40px; padding-inline: 15px; }
  .hint { text-align: right; margin-right: 8px; }
  .mention { font-size: .93em; border-left: 1px solid var(--border); padding-left: 12px; }
  @container project-chat (max-width: 720px) {
    .head { flex-direction: column; align-items: flex-start; gap: 0; }
    .sub { padding-left: 0; border: 0; }
    h1 { font-size: 18px; max-width: 100%; }
    .hint, .chat .new, .index span, .chevron { display: none; }
    .menu .narrow-new { display: flex; }
    header { gap: 2px; min-height: 60px; padding-block: 6px; }
    header button { min-width: 44px; padding-inline: 6px; }
    .chat button, .controls :global(button) { min-height: 44px; }
    .seat b { width: auto; }
    .seat select { flex: 1; min-width: 40%; }
    .status { flex-basis: 100%; }
    .seat, .seat-options { gap: 6px; }
    .search :global(input), textarea, .seat select { font-size: max(16px, var(--text-size, 16px)); }
    .scroll { gap: 12px; padding-top: 12px; }
    .user { max-width: 94%; padding: 6px 12px 10px; }
    .who { gap: 5px; margin-bottom: 4px; }
    .who .actions { gap: 0; }
    .assistant .who b { font-size: .95em; }
    .assistant .who time { font-size: 12px; }
    .assistant .who .account { flex: 1; min-width: 0; max-width: none; }
    .composer textarea { height: 2.15em; resize: vertical; }
    .who :global(.copy), .who .reply, .actions button { padding-inline: 5px; min-height: 36px; }
    .appr { padding: 12px; gap: 8px; }
    .appr pre { font-size: 13px; }
    .appr button { flex: 1; }
    .composer { margin: 8px 0 0; padding: 8px 10px; gap: 4px; }
    .controls { gap: 4px; }
    .controls :global(button) { min-width: 44px; }
  }
  @container project-chat (max-width: 365px) {
    .seats-toggle span, .mention { display: none; }
  }
  @container project-chat (max-height: 620px) {
    header { min-height: 48px; padding-block: 2px; }
    .sub { display: none; }
    .composer { padding-block: 5px; gap: 2px; margin: 5px 0 0; }
    .composer textarea { height: 2.1em; }
    .composer :global(.pending) { max-height: 12cqh; }
    .scroll { padding-block: 6px; gap: 8px; }
  }
  /* With a banner and both rails present the centre can be smaller than a phone. */
  @container project-chat (max-width: 240px) {
    .controls { gap: 0; justify-content: space-between; }
    .controls :global(button), .controls .primary { min-width: 36px; padding-inline: 4px; }
    .controls .primary span { display: none; }
    .appr .row { flex-wrap: wrap; }
  }
  @container project-chat (max-height: 340px) {
    header { min-height: 40px; }
    .chat button, .controls :global(button) { min-height: 36px; }
    .composer { padding-block: 2px; }
  }
  @container project-chat (max-height: 480px) {
    .scroll { scroll-padding-block: 6px; }
    .scroll :global(.slot) { position: relative; bottom: auto; }
  }
</style>
