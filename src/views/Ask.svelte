<script lang="ts">
  import { ask } from "../lib/ask";
  import Attachments from "../lib/Attachments.svelte";
  import AttachButton from "../lib/AttachButton.svelte";
  import MessageImages from "../lib/MessageImages.svelte";
  import { imageInput } from "../lib/images.svelte";
  import { draftFor } from "../lib/timeline.svelte";
  import { isSend } from "../lib/enter";
  import CopyButton from "../lib/CopyButton.svelte";
  import { untrack } from "svelte";
  import JumpNav from "../lib/JumpNav.svelte";
  import OlderMessages from "../lib/OlderMessages.svelte";
  import { chatPlace, historyOf, type Visit } from "../lib/ui131/continuity";
  import { arrive } from "../lib/ui131/continuity/visit";
  import MicButton from "../lib/MicButton.svelte";
  import { dictationTarget, joinText } from "../lib/voice.svelte";
  import { app } from "../lib/state.svelte";
  import { chat } from "../lib/chat.svelte";
  import { api, type Message } from "../lib/api.svelte";
  import BackendMark from "../lib/BackendMark.svelte";
  import Reply from "../lib/Reply.svelte";
  import Markdown from "../lib/Markdown.svelte";
  import GroupChat from "./GroupChat.svelte";
  import RoutingDialog from "../lib/RoutingDialog.svelte";

  // Seats: on unless signed out or limited, or the user turned them off.
  let overrides = $state<Record<string, boolean>>({});
  const usable = (id: string) => !["signed_out", "limited"].includes(app.accountHealth(id));
  const isOn = (id: string) => (overrides[id] ?? usable(id)) && app.accountHealth(id) !== "signed_out";
  const chosen = $derived(app.accounts.filter((a) => isOn(a.id)).map((a) => a.id));

  const draft = $derived(draftFor("ask:" + (chat.view?.chat.id ?? "new")));
  const onDictation = $derived(draft.capture(joinText));
  let scroller: HTMLElement | undefined = $state();

  const v = $derived(chat.view);
  // Ask isn't keyed by chat, so enter again when its chat changes. A group chat enters by itself.
  const askId = $derived(v && v.chat.kind !== "group" ? v.chat.id : null);
  const askProject = $derived(v?.chat.project_id ?? null);
  let visit = $state.raw<Visit>();
  $effect.pre(() => {
    if (!askId) return;
    const place = chatPlace(askId, askProject);
    const here = untrack(() => arrive(place));
    visit = here;
    return () => {
      here.leave();
      visit = undefined;
    };
  });
  const exchanges = $derived.by(() => {
    if (!v) return [];
    const byEx = new Map<number, { user: Message | null; replies: Message[] }>();
    for (const m of v.messages) {
      const e = byEx.get(m.exchange) ?? { user: null, replies: [] };
      if (m.speaker === "user") e.user = m;
      else if (m.speaker === "seat") e.replies.push(m);
      byEx.set(m.exchange, e);
    }
    return [...byEx.entries()].sort((a, b) => a[0] - b[0]).map(([, e]) => e);
  });
  const anyRunning = $derived(!!v && v.messages.some((m) => m.status === "running"));
  const canGroup = $derived(!!v && v.seats.filter((s) => s.role === "ask").length >= 2 && v.has_answer);

  function seatKind(seatId: string | null) {
    return v?.seats.find((s) => s.id === seatId)?.backend ?? "claude";
  }
  function accountName(seatId: string | null) {
    const s = v?.seats.find((x) => x.id === seatId);
    return app.accounts.find((a) => a.id === s?.account_id)?.name ?? "removed account";
  }

  function send() {
    if (chat.verificationFailed || (!v && chat.loading) || (draft.blocked || (!draft.text.trim() && !draft.pending.length)) || chosen.length === 0 || draft.posting) return;
    void chat.send(draft.text, chosen, () => {
      if (!draft.text) scroller?.dispatchEvent(new Event("sent"));
    });
  }
  function onKey(e: KeyboardEvent) {
    if (isSend(e)) {
      e.preventDefault();
      void send();
    }
  }
  async function startGroup() {
    if (!v || !chat.contextReady) return;
    await chat.run(() => api.groupStart(v.chat.id));
    await chat.reload();
  }
  async function remove() {
    if (!v || !chat.contextReady) return;
    const { id, title, association_generation: generation } = v.chat;
    if (!await ask(`Delete “${title}”?`, { ok: "Delete", detail: "This can't be undone.", danger: true })) return;
    const ok = await chat.run(() => api.chatDelete(id, null, generation));
    if (ok !== undefined) {
      await chat.loadRecent();
    }
  }
  const canAttach = $derived(!chat.verificationFailed && (v ? chat.contextReady : !chat.loading));
  const scope = $derived(JSON.stringify(chosen));
</script>

{#if v?.chat.kind === "group"}
  {#key v.chat.id + ":" + v.chat.association_generation}<GroupChat />{/key}
{:else}
  <div class="ask">
    <div class="top row">
      <h1 class="grow title">{v ? v.chat.title : "Ask"}</h1>
      {#if v}
        {#if canGroup}<button onclick={startGroup} disabled={anyRunning || !chat.contextReady} title={anyRunning ? "Wait for the answers to finish" : "Let the models see and answer each other"}>Start group chat</button>{/if}
        <button class="ghost" onclick={() => chat.open(null)}>New chat</button>
        <RoutingDialog targets={v.seats.filter(s => s.role === "ask")} disabled={!chat.contextReady} label="Seat models" />
        <button class="ghost danger" onclick={remove} disabled={anyRunning || !chat.contextReady}>Delete</button>
      {/if}
    </div>

    <div class="scroll" data-pictures bind:this={scroller}>
    {#if v?.has_older}
      {#key v.chat.id}<OlderMessages {scroller} loading={chat.loading} error={chat.error} load={() => void chat.older(scroller)} />{/key}
    {/if}
      {#if !v && chat.loading}<div class="muted">Loading…</div>
      {:else if !v && chat.verificationFailed}
        <div class="empty">
          <p class="muted">Couldn’t open this chat. Retry or start a new chat. Your drafts are separate.</p>
          <button onclick={() => chat.open(null)}>New chat</button>
        </div>
      {:else if !v}
        <div class="empty">
          <p class="muted">Send one prompt to Claude and ChatGPT at the same time and read the answers side by side. Each model sees only your prompts and its own answers. Then, if you like, start a group chat and let them discuss.</p>
        </div>
      {:else}
        {#each exchanges as ex (ex.user?.id ?? ex.replies[0]?.id)}
          {#if ex.user}
            <div class="prompt" data-item={ex.user.id}><span class="hov pc"><CopyButton text={ex.user.text} /></span><MessageImages ids={ex.user.images} /><Markdown text={ex.user.text} /></div>
          {/if}
          <div class="panels" style="--n:{Math.max(1, ex.replies.length)}">
            {#each ex.replies as m (m.id)}
              <div data-item={m.id}><Reply {m} ready={chat.contextReady} kind={seatKind(m.seat_id)} account={accountName(m.seat_id)} /></div>
            {/each}
          </div>
        {/each}
      {/if}
      {#if v && visit}<JumpNav {scroller} {visit} rows={v.messages} history={() => historyOf(chat.loading, chat.contextReady, v?.has_older)} reveal={() => void chat.older(scroller, true)} mine=".prompt" />{/if}
    </div>

    {#if chat.error}<div class="error-box small">{chat.error}</div>{/if}
    {#if chat.verificationFailed}<button onclick={() => chat.verifyAgain()}>Retry</button>{/if}

    {#if v || (!chat.loading && !chat.verificationFailed)}
    <div class="composer card" use:imageInput={{ draft, enabled: canAttach, scope }}>
      <div class="seats row">
        {#each app.accounts as a (a.id)}
          {@const h = app.accountHealth(a.id)}
          <label class="seat row" class:off={!isOn(a.id)} title={h === "signed_out" ? "Signed out: see Settings → Accounts" : h === "limited" ? "At its usage limit" : a.name}>
            <input type="checkbox" checked={isOn(a.id)} disabled={h === "signed_out"} onchange={(e) => (overrides[a.id] = e.currentTarget.checked)} />
            <BackendMark kind={a.kind} size={14} />
            {a.name}
            {#if h === "limited"}<span class="lim">limit</span>{/if}
          </label>
        {/each}
      </div>
      <Attachments {draft} />
    <textarea rows="3" data-keep-focus="composer" placeholder={v ? "Follow up…" : "Ask anything…"} use:dictationTarget={onDictation} bind:value={draft.text} onkeydown={onKey} aria-label="Prompt"></textarea>
      <div class="row">
        <span class="grow small muted">Enter to send · Shift+Enter for a new line · {chosen.length} seat{chosen.length === 1 ? "" : "s"}</span>
        <AttachButton {draft} disabled={!canAttach} /><MicButton onText={onDictation} />
        <button class="primary" onclick={send} disabled={chat.verificationFailed || (!!v && !chat.contextReady) || (draft.blocked || (!draft.text.trim() && !draft.pending.length)) || chosen.length === 0 || draft.posting}>Send</button>
      </div>
    </div>
    {/if}
  </div>
{/if}

<style>
  .ask { height: 100%; display: flex; flex-direction: column; padding: 18px 28px 18px; gap: 12px; }
  .top { gap: 6px; padding-right: 36px; }
  .title { font-size: 18px; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .scroll { flex: 1; overflow: auto; display: flex; flex-direction: column; gap: 12px; padding-bottom: 6px; }
  .empty { max-width: 640px; }
  .prompt { align-self: flex-end; max-width: 75%; background: var(--selected); border-radius: 12px; padding: 8px 14px; }
  .panels { display: grid; grid-template-columns: repeat(var(--n), minmax(300px, 1fr)); gap: 10px; overflow-x: auto; }
  .composer { display: flex; flex-direction: column; gap: 8px; }
  .seats { flex-wrap: wrap; gap: 6px; }
  .seat { border: 1px solid var(--border); border-radius: 999px; padding: 3px 10px 3px 6px; font-size: 13px; cursor: pointer; gap: 6px; }
  .seat.off { opacity: 0.55; }
  .lim { font-size: 11px; color: var(--warn); }
  textarea { resize: vertical; min-height: 64px; }
  .prompt { position: relative; }
  .pc { position: absolute; top: 2px; right: 2px; }
  .hov { opacity: 0; }
  .prompt:hover .hov, .hov:focus-within { opacity: 1; }
  @media (hover: none) { .hov { opacity: 0.7; } }
</style>
