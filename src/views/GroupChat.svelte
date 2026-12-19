<script lang="ts">
  import QuotedMessage from "../lib/QuotedMessage.svelte";
  import { chooseReply, draftFor } from "../lib/replyDraft.svelte";
  import type { Source } from "../lib/inlineReply";
  import { follow } from "../lib/follow";
  import CopyButton from "../lib/CopyButton.svelte";
  import JumpNav from "../lib/JumpNav.svelte";
  import MicButton from "../lib/MicButton.svelte";
  import { joinText } from "../lib/voice.svelte";
  import { saveMessage } from "../lib/knowledge";
  import { app } from "../lib/state.svelte";
  import { chat } from "../lib/chat.svelte";
  import { api } from "../lib/api.svelte";
  import Reply from "../lib/Reply.svelte";
  import Markdown from "../lib/Markdown.svelte";
  import { projects } from "../lib/projects.svelte";

  const v = $derived(chat.view!);
  const seats = $derived(v.seats.filter((s) => s.role === "group"));
  const running = $derived((chat.group?.running ?? v.running_group) || v.messages.some((m) => m.status === "running"));
  let rounds = $state(2);
  const draft = $derived(draftFor("GroupChat:" + v.chat.id));
  let field: HTMLTextAreaElement | undefined = $state();
  function replyTo(message: Source | null) {
    chooseReply(draft, message, field);
  }
  let summarizer = $state<string>("");
  let scroller: HTMLElement | undefined = $state();

  $effect(() => {
    if (!summarizer && seats.length) summarizer = seats[0].account_id;
  });
  // Follow new messages.
  $effect(() => {
    void v.messages.length;
    void Object.values(chat.live).join("").length;
    queueMicrotask(() => follow(scroller));
  });

  function seatKind(seatId: string | null) {
    return v.seats.find((s) => s.id === seatId)?.backend ?? "claude";
  }
  function accountName(seatId: string | null) {
    if (!seatId) return "from the project chat";
    const s = v.seats.find((x) => x.id === seatId);
    return app.accounts.find((a) => a.id === s?.account_id)?.name ?? "removed account";
  }

  async function post() {
    const id = v.chat.id;
    const idle = !running;
    const t = draft.text;
    // "@Claude …" (a seat's name, or its first word) is for that model only.
    const at = t.match(/^\s*@([\w.-]+)/)?.[1]?.toLowerCase();
    const named = at ? seats.find((s) => s.label.toLowerCase() === at || s.label.toLowerCase().split(/[\s(]/)[0] === at) : undefined;
    const only = named?.id ?? (draft.recipient || null);
    const ok = await draft.submit(async (text, reply, _, sendId) =>
      !!await chat.run(async () => {
        await api.groupPost(id, text, reply, sendId, only);
        return true;
      }));
    if (ok && idle) await chat.run(() => api.groupRun(id, 1, only));
  }
  async function remove() {
    if (!confirm(`Delete “${v.chat.title}”? This can't be undone.`)) return;
    if ((await chat.run(() => api.chatDelete(v.chat.id))) !== undefined) {
      await chat.open(null);
      await chat.loadRecent();
    }
  }
  async function link(projectId: string) {
    if ((await chat.run(() => api.chatSetProject(v.chat.id, projectId || null))) !== undefined) await chat.open(v.chat.id);
  }
  const linked = $derived(projects.list.find((p) => p.id === v.chat.project_id) ?? null);
  const hasSummary = $derived(v.messages.some((m) => m.speaker === "summary" && m.status === "done" && m.text.trim()));
  let summarySaved = $state(false);
  async function saveSummary() {
    const pid = v.chat.project_id;
    const last = [...v.messages].reverse().find((m) => m.speaker === "summary" && m.status === "done" && m.text.trim());
    if (!pid || !last) return;
    const ok = await chat.run(() => saveMessage(pid, last.text, "summary", "chat", v.chat.id));
    if (ok !== undefined) summarySaved = true;
  }
  async function toCoordinator() {
    const pid = v.chat.project_id;
    if (!pid) return;
    const ok = await chat.run(() => api.projectGroupToCoordinator(v.chat.id));
    if (ok !== undefined) app.view = { kind: "project", id: pid, section: "chat" };
  }
</script>

<div class="group">
  <div class="top row">
    <div class="grow">
      <h1 class="title">{v.chat.title}</h1>
      <div class="small muted">Group chat · {seats.map((s) => s.label).join(", ")} and you</div>
      <label class="small muted proj">
        Project
        <select value={v.chat.project_id ?? ""} disabled={running} onchange={(e) => link((e.currentTarget as HTMLSelectElement).value)}>
          <option value="">None (no files, no repo)</option>
          {#each projects.list as p (p.id)}<option value={p.id}>{p.name}</option>{/each}
        </select>
        {#if linked}{linked.repo_path ? `· they can read ${linked.repo_path}` : "· this project has no repo folder"}{:else if !projects.list.length}· create a project (with its repo folder) to let them read the code{/if}
      </label>
    </div>
    <button class="ghost" onclick={() => chat.open(null)}>New chat</button>
    <button class="ghost danger" onclick={remove} disabled={running}>Delete</button>
  </div>

  <div class="scroll" bind:this={scroller}>
    {#each v.messages as m (m.id)}
      {#if m.speaker === "user"}
        <div class="user" data-item={m.id}><div class="who small muted row"><span class="grow">{m.label}</span><span class="hov"><button class="ghost tiny" onclick={() => replyTo(m)}>Reply</button><CopyButton text={m.text} /></span></div><QuotedMessage quote={m.reply} {scroller} /><Markdown text={m.text} /></div>
      {:else if m.speaker === "system"}
        <div class="system small muted">{m.text}</div>
      {:else}
        <div class="turn" data-item={m.id}><Reply {m} {replyTo} kind={seatKind(m.seat_id)} account={accountName(m.seat_id)} retry={false} projectId={v.chat.project_id} chatId={v.chat.id} /></div>
      {/if}
    {/each}
    <JumpNav {scroller} reveal={() => v.has_older && chat.reload()} key={v.chat.id} mine=".user" />
    </div>

  {#if chat.group?.trimmed}
    <div class="small notice">The {chat.group.trimmed} oldest messages are no longer sent to the models (the conversation is over about 60,000 characters). Your first message is always kept.</div>
  {/if}
  {#if chat.group?.error}<div class="error-box small">Stopped: {chat.group.error}</div>{/if}
  {#if chat.error}<div class="error-box small">{chat.error}</div>{/if}

  <div class="controls card">
    <div class="row wrap">
      {#if running}
        <span class="small">
          {#if chat.group?.speaker}Round {chat.group.round} of {chat.group.rounds} · {chat.group.speaker} is replying{:else}Working…{/if}
        </span>
        <span class="grow"></span>
        <button class="primary" onclick={() => chat.run(() => api.groupStop(v.chat.id))}>Stop</button>
      {:else}
        <button onclick={() => chat.run(() => api.groupRun(v.chat.id, 1))} title="Each model replies once">Round</button>
        <span class="row small">
          <button onclick={() => chat.run(() => api.groupRun(v.chat.id, rounds))}>Auto rounds</button>
          <select bind:value={rounds} aria-label="Number of rounds" class="n">
            {#each [1, 2, 3, 4, 5] as n (n)}<option value={n}>{n}</option>{/each}
          </select>
        </span>
        <span class="grow"></span>
        <span class="row small">
          <button onclick={() => chat.run(() => api.groupSummarize(v.chat.id, summarizer))}>Summarize with</button>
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
    <QuotedMessage quote={draft.reply} {scroller} cancel={() => replyTo(null)} />
    <textarea rows="2" placeholder="Join in… (sending starts a round when nothing is running)" bind:this={field} bind:value={draft.text} onkeydown={(e) => draft.onKey(e, post)} aria-label="Message"></textarea>
    <div class="row">
      <span class="grow small muted">Enter to send · Shift+Enter for a new line · @name for one model</span>
      <MicButton onText={(t) => (draft.text = joinText(draft.text, t))} />
      <select bind:value={draft.recipient} aria-label="Who answers" title="Who answers your message (or start it with @name)" class="to">
        <option value="">Everyone answers</option>
        {#each seats as s (s.id)}<option value={s.id}>Only {s.label}</option>{/each}
      </select>
      <button class="primary" onclick={post} disabled={draft.sending || !draft.text.trim()}>Send</button>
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
