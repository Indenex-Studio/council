<script lang="ts">
  import { ask } from "../lib/ask";
  import Attachments from "../lib/Attachments.svelte";
  import AttachButton from "../lib/AttachButton.svelte";
  import MessageImages from "../lib/MessageImages.svelte";
  import { imageInput } from "../lib/images.svelte";
  import { untrack } from "svelte";
  import { isSend } from "../lib/enter";
  import CopyButton from "../lib/CopyButton.svelte";
  import JumpNav from "../lib/JumpNav.svelte";
  import OlderMessages from "../lib/OlderMessages.svelte";
  import { chatPlace, historyOf } from "../lib/ui131/continuity";
  import { visitHere } from "../lib/ui131/continuity/visit";
  import MicButton from "../lib/MicButton.svelte";
  import { dictationTarget, joinText } from "../lib/voice.svelte";
  import { saveMessage } from "../lib/knowledge";
  import { app } from "../lib/state.svelte";
  import { chat, groupDraft } from "../lib/chat.svelte";
  import { api } from "../lib/api.svelte";
  import Reply from "../lib/Reply.svelte";
  import RoutingDialog from "../lib/RoutingDialog.svelte";
  import Markdown from "../lib/Markdown.svelte";
  import { projects } from "../lib/projects.svelte";

  const v = $derived(chat.view!);
  const seats = $derived(v.seats.filter((s) => s.role === "group"));
  const running = $derived((chat.group?.running ?? v.running_group) || v.messages.some((m) => m.status === "running"));
  let rounds = $state(2);
  // Both parents key this composer by chat. Deferred textarea reads and mic
  // callbacks must still point at the same draft after the component unmounts.
  const id = untrack(() => v.chat.id);
  const association = untrack(() => v.chat.project_id);
  const generation = untrack(() => v.chat.association_generation);
  const ready = $derived(chat.contextReady && v.chat.association_generation === generation && v.chat.id === id && v.chat.project_id === association);
  const visit = visitHere(chatPlace(id, association));
  const draft = groupDraft(id, association);
  const onDictation = $derived(draft.capture(joinText));
  let summarizer = $state<string>("");
  let scroller: HTMLElement | undefined = $state();

  $effect(() => {
    if (!summarizer && seats.length) summarizer = seats[0].account_id;
  });
  function seatKind(seatId: string | null) {
    return v.seats.find((s) => s.id === seatId)?.backend ?? "claude";
  }
  function accountName(seatId: string | null) {
    if (!seatId) return "from the project chat";
    const s = v.seats.find((x) => x.id === seatId);
    return app.accounts.find((a) => a.id === s?.account_id)?.name ?? "removed account";
  }

  /** Who answers the next message: "" = everyone, else a seat id. */
  let to = $state("");
  function post() {
    if (!ready) return;
    const t = draft.text;
    // "@Claude …" (a seat's name, or its first word) is for that model only.
    const at = t.match(/^\s*@([\w.-]+)/)?.[1]?.toLowerCase();
    const named = at ? seats.find((s) => s.label.toLowerCase() === at || s.label.toLowerCase().split(/[\s(]/)[0] === at) : undefined;
    const only = named?.id ?? (to || null);
    void chat.postGroup(id, only, running).then(() => {
      if (!draft.text) scroller?.dispatchEvent(new Event("sent"));
    });
  }
  function onKey(e: KeyboardEvent) {
    if (isSend(e)) {
      e.preventDefault();
      void post();
    }
  }
  function newChat() {
    const route = app.view;
    if (route.kind === "project" && route.section === "group" && route.chat === id) {
      app.view = { kind: "ask" };
    }
    void chat.open(null);
  }
  async function remove() {
    if (!ready || !await ask(`Delete “${v.chat.title}”?`, { ok: "Delete", detail: "This can't be undone.", danger: true })) return;
    if ((await chat.run(() => api.chatDelete(id, association, generation))) !== undefined) {
      await chat.loadRecent();
    }
  }
  async function link(projectId: string) {
    const route = app.view;
    if (!await chat.relink(id, projectId || null)) return;
    if (association) void projects.loadGroupChats(association);
    if (projectId) void projects.loadGroupChats(projectId);
    void chat.loadRecent();
    if (app.view !== route) return;
    if (projectId) app.view = { kind: "project", id: projectId, section: "group", chat: id };
    else {
      app.view = { kind: "ask" };
      await chat.open(id);
    }
  }
  const linked = $derived(projects.list.find((p) => p.id === v.chat.project_id) ?? null);
  const hasSummary = $derived(!!v.latest_summary);
  let summarySaved = $state(false);
  async function saveSummary() {
    const pid = v.chat.project_id;
    const last = v.latest_summary;
    if (!ready || !pid || !last) return;
    const ok = await chat.run(() => saveMessage(pid, last, "summary", "chat", v.chat.id, generation));
    if (ok !== undefined) summarySaved = true;
  }
  async function toCoordinator() {
    const pid = v.chat.project_id;
    if (!ready || !pid) return;
    const id = v.chat.id;
    const ok = await chat.run(() => api.projectGroupToCoordinator(id, pid, generation));
    if (ok !== undefined && chat.view?.chat.id === id) app.view = { kind: "project", id: pid, section: "chat" };
  }
  const canAttach = $derived(ready);
  const scope = $derived(JSON.stringify([generation, seats.map(s => s.account_id)]));
</script>

<div class="group">
  <div class="top row">
    <div class="grow">
      <h1 class="title">{v.chat.title}</h1>
      <div class="small muted">Group chat · {seats.map((s) => s.label).join(", ")} and you</div>
      <label class="small muted proj">
        Project
        <select value={v.chat.project_id ?? ""} disabled={!ready || running || draft.posting} onchange={(e) => link((e.currentTarget as HTMLSelectElement).value)}>
          <option value="">None (no files, no repo)</option>
          {#each projects.list as p (p.id)}<option value={p.id}>{p.name}</option>{/each}
        </select>
        {#if linked}{linked.repo_path ? `· they can read ${linked.repo_path}` : "· this project has no repo folder"}{:else if !projects.list.length}· create a project (with its repo folder) to let them read the code{/if}
      </label>
    </div>
    <button class="ghost" onclick={newChat}>New chat</button>
    <RoutingDialog projectId={v.chat.project_id} targets={seats} disabled={!ready} label="Seat models" />
    <button class="ghost danger" onclick={remove} disabled={!ready || running}>Delete</button>
  </div>

  <div class="scroll" data-pictures bind:this={scroller}>
    {#if v?.has_older}
      <OlderMessages {scroller} loading={chat.loading} error={chat.error} load={() => void chat.older(scroller)} />
    {/if}
    {#each v.messages as m (m.id)}
      {#if m.speaker === "user"}
        <div class="user" data-item={m.id}><div class="who small muted row"><span class="grow">{m.label}</span><span class="hov"><CopyButton text={m.text} /></span></div><MessageImages ids={m.images} /><Markdown text={m.text} projectId={v.chat.project_id} /></div>
      {:else if m.speaker === "system"}
        <div class="system small muted">{m.text}</div>
      {:else}
        <div class="turn" data-item={m.id}><Reply {m} kind={seatKind(m.seat_id)} account={accountName(m.seat_id)} retry={false} {ready} {generation} projectId={v.chat.project_id} chatId={v.chat.id} /></div>
      {/if}
    {/each}
    <JumpNav {scroller} {visit} rows={v.messages} history={() => historyOf(chat.loading, chat.contextReady, v.has_older)} reveal={() => void chat.older(scroller, true)} />
    </div>

  {#if chat.group?.trimmed}
    <div class="small notice">The {chat.group.trimmed} oldest messages are no longer sent to the models (the conversation is over about 60,000 characters). Your first message is always kept.</div>
  {/if}
  {#if chat.group?.error}<div class="error-box small">Stopped: {chat.group.error}</div>{/if}
  {#if draft.postError}<div class="error-box small">{draft.postError}</div>{/if}
  {#if chat.error}<div class="error-box small">{chat.error}</div>{/if}
  {#if chat.verificationFailed}<button onclick={() => chat.verifyAgain()}>Retry</button>{/if}

  <div class="controls card" use:imageInput={{ draft, enabled: canAttach, scope }}>
    <div class="row wrap">
      {#if !ready}<span class="small muted">Checking chat…</span>
      {:else if running}
        <span class="small">
          {#if chat.group?.speaker}Round {chat.group.round} of {chat.group.rounds} · {chat.group.speaker} is replying{:else}Working…{/if}
        </span>
        <span class="grow"></span>
        <button class="primary" onclick={() => chat.run(() => api.groupStop(id, association, generation))}>Stop</button>
      {:else}
        <button onclick={() => chat.run(() => api.groupRun(id, 1, null, association, v.chat.association_generation))} title="Each model replies once">Round</button>
        <span class="row small">
          <button onclick={() => chat.run(() => api.groupRun(id, rounds, null, association, v.chat.association_generation))}>Auto rounds</button>
          <select bind:value={rounds} aria-label="Number of rounds" class="n">
            {#each [1, 2, 3, 4, 5] as n (n)}<option value={n}>{n}</option>{/each}
          </select>
        </span>
        <span class="grow"></span>
        <span class="row small">
          <button onclick={() => chat.run(() => api.groupSummarize(id, summarizer, association, generation))}>Summarize with</button>
          <select bind:value={summarizer} aria-label="Model that summarizes" class="who-sel">
            {#each seats as s (s.id)}<option value={s.account_id}>{s.label}</option>{/each}
          </select>
        </span>
        {#if v.chat.project_id}
          <button onclick={saveSummary} disabled={!hasSummary || summarySaved} title={hasSummary ? "Save the latest summary to the project's Knowledge" : "Summarize first"}>{summarySaved ? "Summary saved" : "Save summary to Knowledge"}</button>
          <button onclick={toCoordinator} disabled={!hasSummary} title={hasSummary ? "Send the latest summary to the project's coordinator, so it can act on it" : "Summarize first"}>Send summary to coordinator</button>
        {/if}
      {/if}
    </div>
    {#if draft.pending.length || v.messages.some(m => m.images?.length)}
      <div class="small muted">Rounds and summaries include up to 10 images totaling 20 MiB, newest messages first. Older images may be omitted.</div>
    {/if}
    <Attachments {draft} />
    <textarea rows="2" data-keep-focus="composer" placeholder="Join in… (sending starts a round when nothing is running)" use:dictationTarget={onDictation} bind:value={draft.text} onkeydown={onKey} aria-label="Message"></textarea>
    <div class="row">
      <span class="grow small muted">Enter to send · Shift+Enter for a new line · @name for one model</span>
      <AttachButton {draft} disabled={!canAttach} /><MicButton onText={onDictation} />
      <select bind:value={to} aria-label="Who answers" title="Who answers your message (or start it with @name)" class="to">
        <option value="">Everyone answers</option>
        {#each seats as s (s.id)}<option value={s.id}>Only {s.label}</option>{/each}
      </select>
      <button class="primary" onclick={post} disabled={!ready || draft.posting || (draft.blocked || (!draft.text.trim() && !draft.pending.length))}>Send</button>
    </div>
  </div>
</div>

<style>
  .proj { display: flex; gap: 6px; align-items: center; flex-wrap: wrap; margin-top: 4px; }
  .proj select { width: auto; }
  .group { height: 100%; display: flex; flex-direction: column; padding: 18px 28px; gap: 10px; }
  .top { padding-right: 36px; gap: 6px; }
  .title { font-size: 18px; margin: 0; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .scroll { flex: 1; overflow: auto; display: flex; flex-direction: column; gap: 10px; }
  .user { align-self: flex-end; max-width: 75%; background: var(--selected); border-radius: 12px; padding: 6px 14px 8px; }
  .who { margin-bottom: 2px; }
  .system { text-align: center; padding: 4px; }
  .turn { max-width: 860px; }
  .controls { display: flex; flex-direction: column; gap: 8px; }
  .wrap { flex-wrap: wrap; }
  .n { width: 56px; }
  .who-sel { width: auto; max-width: 200px; }
  .notice { background: color-mix(in srgb, var(--warn) 12%, transparent); border-radius: 6px; padding: 6px 10px; }
  textarea { resize: vertical; }
  .to { width: auto; }
  .hov { opacity: 0; }
  .user:hover .hov, .hov:focus-within { opacity: 1; }
  @media (hover: none) { .hov { opacity: 0.7; } }
</style>
