<script lang="ts">
  import { Timeline } from "../lib/timeline.svelte";
  import { projectDraft } from "../lib/projectDrafts.svelte";
  import { onMount, tick, untrack } from "svelte";
  import { isSend } from "../lib/enter";
  import ToolRun from "../lib/ToolRun.svelte";
  import { groupItems } from "../lib/toolrun";
  import CopyButton from "../lib/CopyButton.svelte";
  import JumpNav from "../lib/JumpNav.svelte";
  import MicButton from "../lib/MicButton.svelte";
  import { dictationTarget, joinText } from "../lib/voice.svelte";
  import { app } from "../lib/state.svelte";
  import { projects, statusInfo } from "../lib/projects.svelte";
  import { api, visualUrl, type Item, type Project, type ProjectInput } from "../lib/api.svelte";
  import BackendMark from "../lib/BackendMark.svelte";
  import Markdown from "../lib/Markdown.svelte";
  import DecisionCard from "../lib/DecisionCard.svelte";
  import RoutingDialog from "../lib/RoutingDialog.svelte";
  import ChatIndex from "../lib/ChatIndex.svelte";
  import { questionOptions } from "../lib/questions";
  import { parkMessage, saveMessage } from "../lib/knowledge";

  let { project }: { project: Project } = $props();
  // The parent keys this component by conversation, including all asynchronous actions.
  const timeline = new Timeline<import("../lib/api.svelte").ProjectChat>(untrack(() => project.id), false, () => scroller,
    untrack(() => JSON.stringify([project.coordinator_account_id, project.reviewer_account_id])));
  const draft = projectDraft(timeline.id);
  const onDictation = draft.capture(joinText);
  onMount(() => timeline.start());
  let showIndex = $state(false);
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
  async function jumpTo(id: string) {
    if (c?.has_older && !c.items.some(i => i.id === id)) {
      await timeline.older(true);
      await tick();
    }
    if (!timeline.active) return;
    scroller?.dispatchEvent(new Event("unpin"));
    const el = scroller?.querySelector<HTMLElement>(`[data-item="${CSS.escape(id)}"]`);
    if (!el) return;
    el.scrollIntoView({ block: "center", behavior: "smooth" });
    el.classList.add("flash");
    setTimeout(() => el.classList.remove("flash"), 2200);
  }
  function onWinKey(e: KeyboardEvent) {
    if ((e.ctrlKey || e.metaKey) && !e.shiftKey && e.key.toLowerCase() === "f") {
      e.preventDefault();
      showIndex = true;
    }
  }
  // Images pasted, dropped or attached, saved and waiting to go with the next message.

  let picker: HTMLInputElement | undefined = $state();
  let dragging = $state(false);
  const readUrl = (f: Blob) => new Promise<string>((ok, bad) => { const r = new FileReader(); r.onload = () => ok(String(r.result)); r.onerror = () => bad(r.error); r.readAsDataURL(f); });
  async function addImages(files: Blob[]) {
    if (!timeline.canAct) return;
    for (const f of files.filter((f) => f.type.startsWith("image/"))) {
      draft.adding++;
      try {
        const url = await readUrl(f);
        const id = await timeline.mutate(() => api.chatImageAdd(url));
        if (!id) return;
        draft.pending = [...draft.pending, { id, url }];
      } catch (e) {
        projects.error = String(e);
      } finally {
        draft.adding--;
      }
    }
  }
  function onPaste(e: ClipboardEvent) {
    const files = [...(e.clipboardData?.items ?? [])].filter((i) => i.kind === "file" && i.type.startsWith("image/")).map((i) => i.getAsFile()).filter((f): f is File => !!f);
    if (files.length) {
      e.preventDefault();
      void addImages(files);
    }
  }
  function onDrop(e: DragEvent) {
    dragging = false;
    const files = [...(e.dataTransfer?.files ?? [])].filter((f) => f.type.startsWith("image/"));
    if (files.length) {
      e.preventDefault();
      void addImages(files);
    }
  }
  const blocks = $derived(groupItems(items));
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
  const openDecisions = $derived(timeline.canAct ? (c?.decisions ?? []).filter(d => !d.answer && d.project_id === project.id && (!d.thread_id || currentSeat(d.thread_id) || !seatIds.includes(d.thread_id))) : []);
  const busy = (s?: string) => !!s && ["starting", "working", "waiting_for_you"].includes(s);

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
        await projects.load();
        await timeline.refresh();
      } finally { changingSeat = false; }
    });
  }
  async function send() {
    if (!project.coordinator_account_id) return;
    const sent = await timeline.mutate(() => draft.send((text, images) => api.projectChatSend(timeline.id, text, images)));
    if (sent) {
      if (!draft.text) scroller?.dispatchEvent(new Event("sent"));
      await timeline.refresh();
    }
  }
  function onKey(e: KeyboardEvent) {
    if (isSend(e)) {
      e.preventDefault();
      void send();
    }
  }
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
  function seatOf(i: Pick<Item, "thread_id">): { name: string; kind: "claude" | "codex" } {
    const isRev = c?.reviewer?.id === i.thread_id;
    const acct = app.accounts.find(a => a.id === (isRev ? c?.reviewer : c?.coordinator)?.account_id);
    const th = isRev ? c?.reviewer : c?.coordinator;
    return { name: isRev ? `Reviewer · ${acct?.name ?? ""}` : `Coordinator · ${acct?.name ?? ""}`, kind: (th?.backend ?? acct?.kind ?? "claude") as "claude" | "codex" };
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
</script>

<svelte:window onkeydown={onWinKey} />

{#snippet replyHeader(thread_id: string, item?: Item)}
  {@const seat = seatOf({ thread_id })}
  <div class="who small row">
    <BackendMark kind={seat.kind} size={13} />
    <span class="muted grow">{seat.name}</span>
    <span class="save"><CopyButton text={item?.text ?? ""} /></span>
    <button class="ghost tiny save" onclick={() => item && saveItem(item)} disabled={!timeline.canAct || !item || savedItems[item.id]} title="Save this reply to Knowledge">{item && savedItems[item.id] ? "Saved" : "Save to Knowledge"}</button>
    <button class="ghost tiny save" onclick={() => item && parkItem(item)} disabled={!timeline.canAct || !item || parkedItems[item.id]} title="Put this on the parking lot">{item && parkedItems[item.id] ? "Parked" : "Park"}</button>
  </div>
{/snippet}

<div class="chat">
  <header class="row">
    <div class="grow head">
      <h1 class="title">{project.name}</h1>
      <span class="small muted sub" title="The coordinator plans the work and runs workers; you can talk to any worker directly from its thread.">Project chat</span>
    </div>
    <button class="ghost" class:on={showIndex} onclick={() => (showIndex = !showIndex)} aria-expanded={showIndex} title="Your questions in this chat, and search (Ctrl+F)">🔎 Index</button>
    <div class="menu-wrap">
      <button class="ghost more" onclick={() => (menuOpen = !menuOpen)} aria-expanded={menuOpen} aria-label="More" title="More">⋯</button>
      {#if menuOpen}
        <button class="scrim" aria-label="Close menu" onclick={() => (menuOpen = false)}></button>
        <div class="menu card" role="menu">
          {#if app.settings?.github_enabled && project.github_repo}<button class="ghost" role="menuitem" onclick={() => { menuOpen = false; picking = !picking; if (picking) void loadIssues(); }} disabled={!timeline.canAct || !project.coordinator_account_id}>Start from a GitHub issue…</button>{/if}
          <button class="ghost" role="menuitem" onclick={setupWalkthrough} disabled={!timeline.canAct || !project.coordinator_account_id}>Set up with the coordinator</button>
          <button class="ghost" role="menuitem" onclick={() => { menuOpen = false; app.view = { kind: "project", id: project.id, section: "settings" }; }}>Project settings</button>
        </div>
      {/if}
    </div>
    <button onclick={openGroup} disabled={!timeline.canAct || !project.coordinator_account_id || !project.reviewer_account_id} title={project.reviewer_account_id ? "Let the coordinator's and the second seat's models discuss, starting from this chat" : "Pick a second seat first"}>Group chat</button>
    <button class="primary" onclick={() => (app.view = { kind: "project", id: project.id, section: "new_thread" })}>New thread</button>
  </header>

  <div class="seats row wrap small">
    <span class="seat row">
      <span class="muted">Coordinator</span>
      <select disabled={!timeline.canAct || changingSeat} value={project.coordinator_account_id ?? ""} onchange={(e) => saveSeat({ coordinator_account_id: e.currentTarget.value || null })} aria-label="Coordinator account">
        <option value="">pick an account…</option>
        {#each app.accounts as a (a.id)}<option value={a.id}>{a.name} ({a.kind === "claude" ? "Claude" : "Codex"})</option>{/each}
      </select>
      {#if coordinator}<span class="dot {statusInfo[coordinator.status]?.dot}" title={statusInfo[coordinator.status]?.label}></span>{/if}
      {#if coordinator}<button class="ghost" disabled={!timeline.canAct || !busy(coordinator.status)} onclick={() => timeline.mutate(() => api.seatInterrupt(project.id, "coordinator", coordinator!))}>Interrupt</button>{/if}
      {#if coordinator}<button class="ghost" disabled={!timeline.canAct || !c?.coordinator_running} onclick={() => timeline.mutate(() => api.seatStop(project.id, "coordinator", coordinator!))}>Stop</button>{/if}
    </span>
    <span class="seat row">
      <span class="muted">Second seat</span>
      <select disabled={!timeline.canAct || changingSeat} value={project.reviewer_account_id ?? ""} onchange={(e) => saveSeat({ reviewer_account_id: e.currentTarget.value || null })} aria-label="Second seat account">
        <option value="">none</option>
        {#each app.accounts.filter((a) => a.id !== project.coordinator_account_id) as a (a.id)}<option value={a.id}>{a.name} ({a.kind === "claude" ? "Claude" : "Codex"})</option>{/each}
      </select>
      {#if project.reviewer_account_id}
        <label class="row"><input disabled={!timeline.canAct} type="checkbox" checked={project.both_reply} onchange={(e) => saveSeat({ both_reply: e.currentTarget.checked })} /> both reply</label>
        {#if reviewer}<button class="ghost" disabled={!timeline.canAct || !c?.reviewer_running} onclick={() => timeline.mutate(() => api.seatStop(project.id, "reviewer", reviewer!))}>Stop</button>{/if}
      {/if}
    </span>
    <RoutingDialog projectId={project.id} targets={[...(coordinator ? [coordinator] : []), ...(reviewer ? [reviewer] : [])]} disabled={!timeline.canAct} label="Seat models" />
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
  {#if showIndex}<ChatIndex projectId={project.id} items={searchItems ?? items} {seatIds} onJump={jumpTo} onClose={() => (showIndex = false)} />{/if}

  {#if timeline.canAct && !setupDone && project.coordinator_account_id && (c?.items.length ?? 0) > 0}
    <div class="setup-tip row small">
      <span class="grow">New project? The coordinator can check your accounts, GitHub, tools and project switches and walk you through them (you approve every change).</span>
      <button onclick={setupWalkthrough}>Set up</button>
      <button class="ghost" onclick={dismissSetup} aria-label="Dismiss" title="Don't show again">×</button>
    </div>
  {/if}

  {#if picking && timeline.canAct}
    <div class="card picker">
      <div class="row"><input type="text" class="grow" placeholder="Search issues (GitHub search syntax)" bind:value={issueSearch} onkeydown={(e) => e.key === "Enter" && loadIssues()} aria-label="Search issues" /><button onclick={loadIssues}>Search</button><button class="ghost" onclick={() => (picking = false)}>×</button></div>
      <div class="small muted">Open, unclaimed issues in {project.github_repo}. Picking one hands it to the coordinator.</div>
      <div class="ilist">
        {#if issues === null}<span class="small muted">Loading…</span>{/if}
        {#each issues ?? [] as i (i.number)}
          <button disabled={!timeline.canAct} class="ghost irow row" onclick={() => pick(i.number)}><span class="muted">#{i.number}</span><span class="grow">{i.title}</span><span class="small muted">{i.labels.join(", ")}</span></button>
        {/each}
      </div>
    </div>
  {/if}

  <div class="scroll" bind:this={scroller}>
    {#if timeline.error}<div class="error-box small">{timeline.error} <button disabled={timeline.loading} onclick={() => timeline.refresh()}>Retry</button></div>{/if}
    {#if c?.has_older}
      <button class="ghost small" disabled={timeline.loading} onclick={() => timeline.older()}>Load older messages</button>
    {/if}
    {#if !c}<div class="muted">Loading…</div>
    {:else if c.items.length === 0}
      <div class="empty muted">
        {#if !project.coordinator_account_id}Pick the coordinator's account above, then tell it what you want done.{:else}Tell the coordinator what you want done. It will split the work into threads and start workers.
          <div><button disabled={!timeline.canAct} class="primary setup" onclick={setupWalkthrough}>Set up with the coordinator</button></div>
          <div class="small">New here? The coordinator checks your accounts, GitHub, tools and project switches, and walks you through them. You approve every change.</div>{/if}
        {#if project.reviewer_account_id}<br /><span class="small">Mention <code>@reviewer</code> to ask the second seat{project.both_reply ? " (both reply to every message now)" : ""}.</span>{/if}
      </div>
    {/if}
    {#each blocks as b, bi (b.id)}
      {#if b.tools}
        <ToolRun tools={b.tools} active={bi === blocks.length - 1 && !!((coordinator && c?.coordinator_running) || (reviewer && c?.reviewer_running))} />
      {:else}
      {@const i = b.item}
      {#if i.kind === "user"}
        <div class="user" data-item={i.id}><div class="who small muted row"><span class="grow">{i.label}</span><span class="hov"><CopyButton text={i.text} /></span></div>{#if i.data?.images?.length}<div class="imgs">{#each i.data.images as id (id)}<a href={visualUrl(id)} target="_blank" rel="noreferrer"><img src={visualUrl(id)} alt="Pasted" loading="lazy" /></a>{/each}</div>{/if}{#if i.text.trim()}<Markdown text={i.text} />{/if}</div>
      {:else if i.kind === "assistant"}
        <div class="assistant" data-item={i.id} data-seat={i.thread_id}>
          {@render replyHeader(i.thread_id, i)}
          <Markdown text={i.text} />
          {#if i.id === lastReply && currentSeat(i.thread_id)}
            {@const opts = questionOptions(i.text)}
            {#if opts.length}<div class="picks">{#each opts as o (o)}<button disabled={!timeline.canAct} class="pick" onclick={() => pickOption(o)}>{o}</button>{/each}<span class="small muted">or type your own answer below</span></div>{/if}
          {/if}
        </div>
      {:else if i.kind === "note"}
        <div class="note small muted">{i.text.replace(/^\[Council\]\s*/, "")}</div>
      {:else if i.kind === "tool"}
        <button class="ghost tool small row" onclick={() => (expanded[i.id] = !expanded[i.id])}>
          <span class="mono ell grow">{i.label === "mcp" ? "⚙ " : "$ "}{i.text}</span><span class="muted">{i.status === "running" ? "…" : i.status === "error" ? "failed" : ""}</span>
        </button>
        {#if expanded[i.id]}<pre class="io">{JSON.stringify(i.data?.input ?? {}, null, 2)}{i.data?.output ? `\n\n${i.data.output}` : ""}</pre>{/if}
      {:else if i.kind === "approval" && timeline.canAct}
        <div class="card appr">
          <div class="small muted">The coordinator wants to do something outside its permissions</div>
          <b>{i.text}</b>
          {#if timeline.canApprove(i) && currentSeat(i.thread_id)}
            <div class="row">
              <button class="primary" disabled={!timeline.canAct} onclick={() => timeline.mutate(() => api.threadAnswer(i.thread_id, i.id, true))}>Approve</button>
              <button disabled={!timeline.canAct} onclick={() => timeline.mutate(() => api.threadAnswer(i.thread_id, i.id, false))}>Deny</button>
            </div>
          {:else}<span class="small muted">{i.status}</span>{/if}
        </div>
      {:else if i.kind === "error"}
        <div class="error-box small">{i.text}</div>
      {:else if i.kind === "system"}
        <div class="note small muted">{i.text}</div>
      {/if}
      {/if}
    {/each}
    {#each [coordinator, reviewer] as th, k (k)}
      {#if th && timeline.live[th.id]}
        <div class="assistant live" data-seat={th.id}>
          {@render replyHeader(th.id)}
          <Markdown streaming text={timeline.live[th.id]} />
        </div>
      {:else if th && th.status === "working"}
        <div class="small muted working"><span class="dot work"></span> {th.kind === "reviewer" ? "Reviewer" : "Coordinator"}: {th.last_activity ?? "thinking…"}</div>
      {/if}
    {/each}
    {#if c}<JumpNav {scroller} reveal={() => c?.has_older && timeline.older(true)} key={"project:" + project.id} mine=".user" />{/if}
    </div>

  {#each openDecisions as d (d.id)}<DecisionCard {d} canAnswer={() => timeline.canAct} />{/each}
  {#if projects.error}<div class="error-box small">{projects.error}</div>{/if}

  <div class="composer card" class:dragging role="group" aria-label="Message box" ondragover={(e) => { if ([...(e.dataTransfer?.items ?? [])].some((i) => i.kind === "file")) { e.preventDefault(); dragging = true; } }} ondragleave={() => (dragging = false)} ondrop={onDrop}>
    {#if draft.pending.length || draft.adding}
      <div class="pending">
        {#each draft.pending as p, k (p.id)}<span class="thumb"><img src={p.url} alt="To send" /><button class="ghost x" onclick={() => (draft.pending = draft.pending.filter((_, j) => j !== k))} title="Remove" aria-label="Remove image">×</button></span>{/each}
        {#if draft.adding}<span class="small muted">Adding…</span>{/if}
      </div>
    {/if}
    <textarea rows="3" use:dictationTarget={onDictation} bind:value={draft.text} onkeydown={onKey} onpaste={onPaste} placeholder={project.coordinator_account_id ? "What should get done? (paste or drop images too)" : "Pick the coordinator's account first"} aria-label="Message" disabled={!project.coordinator_account_id}></textarea>
    <div class="row"><span class="grow small muted">Enter to send · Shift+Enter for a new line{project.reviewer_account_id ? " · @reviewer for the second seat" : ""}</span><input type="file" accept="image/*" multiple hidden bind:this={picker} onchange={(e) => { void addImages([...(e.currentTarget.files ?? [])]); e.currentTarget.value = ""; }} /><button class="ghost attach" onclick={() => picker?.click()} disabled={!timeline.canAct || !project.coordinator_account_id} title="Attach images" aria-label="Attach images">📎</button><MicButton onText={onDictation} disabled={!project.coordinator_account_id} /><button class="primary" onclick={send} disabled={!timeline.canAct || (!draft.text.trim() && !draft.pending.length) || draft.sending || !!draft.adding || !project.coordinator_account_id}>Send</button></div>
  </div>
</div>

<style>
  .chat { height: 100%; display: flex; flex-direction: column; padding: 16px 24px; gap: 8px; }
  header { padding-right: 36px; gap: 8px; }
  .title { font-size: 18px; margin: 0; }
  .wrap { flex-wrap: wrap; }
  .seats { gap: 16px; padding: 6px 0; border-bottom: 1px solid var(--border); }
  .head { display: flex; align-items: baseline; gap: 10px; min-width: 0; }
  .head .title { margin: 0; }
  .sub { white-space: nowrap; }
  .menu-wrap { position: relative; }
  .more { font-size: 18px; padding: 2px 10px; line-height: 1; }
  .menu { position: absolute; right: 0; top: calc(100% + 4px); z-index: 20; display: flex; flex-direction: column; padding: 4px; min-width: 240px; }
  .menu button { text-align: left; padding: 6px 10px; }
  .scrim { position: fixed; inset: 0; background: transparent; border: 0; z-index: 19; padding: 0; }
  .setup-tip { gap: 8px; padding: 6px 10px; margin: 6px 0; background: color-mix(in srgb, var(--accent) 10%, transparent); border: 1px solid color-mix(in srgb, var(--accent) 30%, transparent); border-radius: var(--radius); }
  .seat { gap: 6px; }
  .seat select { width: auto; padding: 3px 6px; }
  .seat button { padding: 2px 8px; }
  .scroll { flex: 1; overflow: auto; display: flex; flex-direction: column; gap: 8px; padding: 6px 0; }
  .empty { padding: 30px 10px; text-align: center; }
  .empty .setup { margin: 14px 0 6px; }
  .user { align-self: flex-end; max-width: 80%; background: var(--selected); border-radius: 12px; padding: 6px 14px 8px; }
  .who { margin-bottom: 2px; gap: 6px; }
  .assistant { max-width: 900px; background: var(--surface); border: 1px solid var(--border); border-radius: 12px; padding: 10px 16px 12px; }
  .save { font-size: 11.5px; padding: 0 6px; opacity: 0; }
  .assistant:hover .save, .save:focus-visible, .save:disabled { opacity: 1; }
  @media (hover: none) { .save { opacity: 0.7; } }
  .live { opacity: 0.85; }
  .note { border-left: 3px solid var(--border); padding: 2px 10px; }
  .tool { border: 1px solid var(--border); border-radius: 6px; padding: 2px 8px; text-align: left; max-width: 900px; }
  .ell { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .io { margin: 0; background: var(--code-bg); padding: 8px; font-family: var(--mono); font-size: 12px; white-space: pre-wrap; max-height: 300px; overflow: auto; border-radius: 6px; }
  .appr { display: flex; flex-direction: column; gap: 6px; padding: 10px 12px; }
  .working { display: flex; gap: 6px; align-items: center; }
  .picker { display: flex; flex-direction: column; gap: 6px; padding: 10px; max-height: 45%; }
  .ilist { overflow: auto; display: flex; flex-direction: column; }
  .irow { text-align: left; gap: 8px; padding: 4px 6px; }
  header .on { background: var(--selected); }
  header button { white-space: nowrap; }
  .picks { display: flex; flex-wrap: wrap; gap: 6px; align-items: center; margin-top: 8px; }
  .pick { border: 1px solid var(--accent); border-radius: 999px; padding: 4px 12px; text-align: left; }
  .pick:hover { background: var(--selected); }
  .composer { display: flex; flex-direction: column; gap: 6px; padding: 10px; }
  .composer.dragging { outline: 2px dashed var(--accent); }
  .pending { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; }
  .thumb { position: relative; }
  .thumb img { height: 64px; max-width: 120px; object-fit: cover; border-radius: 6px; border: 1px solid var(--border); display: block; }
  .thumb .x { position: absolute; top: -6px; right: -6px; width: 20px; height: 20px; padding: 0; border-radius: 999px; background: var(--surface); border: 1px solid var(--border); line-height: 1; }
  .attach { padding: 4px 8px; }
  .imgs { display: flex; flex-wrap: wrap; gap: 6px; margin: 4px 0; }
  .imgs img { max-height: 220px; max-width: 100%; border-radius: 6px; border: 1px solid var(--border); display: block; }
  textarea { resize: vertical; }
  .hov { opacity: 0; }
  .user:hover .hov, .hov:focus-within { opacity: 1; }
  @media (hover: none) { .hov { opacity: 0.7; } }

  /* Keep the same line breaks when streaming ends or seat controls change. */
  .live .save, .seat button:disabled { visibility: hidden; }
  .chat .seat, .chat .seat select { min-width: 0; }
  .assistant .who { flex-wrap: wrap; }
</style>
