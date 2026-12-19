<script lang="ts">
  import QuotedMessage from "../lib/QuotedMessage.svelte";
  import { chooseReply, draftFor } from "../lib/replyDraft.svelte";
  import type { Source } from "../lib/inlineReply";
  import CopyButton from "../lib/CopyButton.svelte";
  import JumpNav from "../lib/JumpNav.svelte";
  import MicButton from "../lib/MicButton.svelte";
  import { joinText } from "../lib/voice.svelte";
  import { app } from "../lib/state.svelte";
  import { chat } from "../lib/chat.svelte";
  import { api, type Message } from "../lib/api.svelte";
  import BackendMark from "../lib/BackendMark.svelte";
  import Reply from "../lib/Reply.svelte";
  import Markdown from "../lib/Markdown.svelte";
  import GroupChat from "./GroupChat.svelte";

  // Seats: on unless signed out or limited, or the user turned them off.
  let overrides = $state<Record<string, boolean>>({});
  const usable = (id: string) => !["signed_out", "limited"].includes(app.accountHealth(id));
  const isOn = (id: string) => (overrides[id] ?? usable(id)) && app.accountHealth(id) !== "signed_out";
  const chosen = $derived(app.accounts.filter((a) => isOn(a.id)).map((a) => a.id));

  const v = $derived(chat.view);
  const draft = $derived(draftFor("Ask:" + (v?.chat.id ?? "")));
  let field: HTMLTextAreaElement | undefined = $state();
  function replyTo(message: Source | null) {
    chooseReply(draft, message, field);
  }
  let scroller: HTMLElement | undefined = $state();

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
  const canGroup = $derived(!!v && v.seats.filter((s) => s.role === "ask").length >= 2 && v.messages.some((m) => m.speaker === "seat" && m.status === "done"));

  function seatKind(seatId: string | null) {
    return v?.seats.find((s) => s.id === seatId)?.backend ?? "claude";
  }
  function accountName(seatId: string | null) {
    const s = v?.seats.find((x) => x.id === seatId);
    return app.accounts.find((a) => a.id === s?.account_id)?.name ?? "removed account";
  }

  async function send() {
    if (!chosen.length) return;
    const origin = draft;
    const ok = await origin.submit((text, reply, _, sendId) => chat.send(text, chosen, reply, sendId));
    if (ok && origin === draft) {
      const root = scroller;
      // Your question near the top, its answers growing below it.
      setTimeout(() => {
        if (root !== scroller || origin !== draft) return;
        const all = scroller?.querySelectorAll<HTMLElement>(".prompt[data-item]");
        const el = all?.[all.length - 1];
        if (scroller && el) scroller.scrollTo({ top: Math.max(0, el.getBoundingClientRect().top - scroller.getBoundingClientRect().top + scroller.scrollTop - 12), behavior: "smooth" });
      }, 60);
    }
  }
  async function startGroup() {
    if (!v) return;
    await chat.run(() => api.groupStart(v.chat.id));
    await chat.reload();
  }
  async function remove() {
    if (!v || !confirm(`Delete “${v.chat.title}”? This can't be undone.`)) return;
    const ok = await chat.run(() => api.chatDelete(v.chat.id));
    if (ok !== undefined) {
      await chat.open(null);
      await chat.loadRecent();
    }
  }
</script>

{#if v?.chat.kind === "group"}
  <GroupChat />
{:else}
  <div class="ask">
    <div class="top row">
      <h1 class="grow title">{v ? v.chat.title : "Ask"}</h1>
      {#if v}
        {#if canGroup}<button onclick={startGroup} disabled={anyRunning} title={anyRunning ? "Wait for the answers to finish" : "Let the models see and answer each other"}>Start group chat</button>{/if}
        <button class="ghost" onclick={() => chat.open(null)}>New chat</button>
        <button class="ghost danger" onclick={remove} disabled={anyRunning}>Delete</button>
      {/if}
    </div>

    <div class="scroll" bind:this={scroller}>
      {#if !v}
        <div class="empty">
          <p class="muted">Send one prompt to Claude and ChatGPT at the same time and read the answers side by side. Each model sees your prompts, its own answers and any excerpts you quote. Then, if you like, start a group chat and let them discuss.</p>
        </div>
      {:else}
        {#each exchanges as ex, i (i)}
          {#if ex.user}
            <div class="prompt" data-item={ex.user.id}><span class="hov pc"><button class="ghost tiny" onclick={() => replyTo(ex.user!)}>Reply</button><CopyButton text={ex.user.text} /></span><QuotedMessage quote={ex.user.reply} {scroller} /><Markdown text={ex.user.text} /></div>
          {/if}
          <div class="panels" style="--n:{Math.max(1, ex.replies.length)}">
            {#each ex.replies as m (m.id)}
              <Reply {m} {replyTo} kind={seatKind(m.seat_id)} account={accountName(m.seat_id)} />
            {/each}
          </div>
        {/each}
      {/if}
      <JumpNav {scroller} reveal={() => v?.has_older && chat.reload()} key={v?.chat.id ?? ""} mine=".prompt" />
    </div>

    {#if chat.error}<div class="error-box small">{chat.error}</div>{/if}

    <div class="composer card">
      <div class="seats row">
        {#each app.accounts as a (a.id)}
          {@const h = app.accountHealth(a.id)}
          <label class="seat row" class:off={!isOn(a.id)} title={h === "signed_out" ? "Signed out: see Check setup" : h === "limited" ? "At its usage limit" : a.name}>
            <input type="checkbox" checked={isOn(a.id)} disabled={h === "signed_out"} onchange={(e) => (overrides[a.id] = e.currentTarget.checked)} />
            <BackendMark kind={a.kind} size={14} />
            {a.name}
            {#if h === "limited"}<span class="lim">limit</span>{/if}
          </label>
        {/each}
      </div>
      <QuotedMessage quote={draft.reply} {scroller} cancel={() => replyTo(null)} />
      <textarea rows="3" placeholder={v ? "Follow up…" : "Ask anything…"} bind:this={field} bind:value={draft.text} onkeydown={(e) => draft.onKey(e, send)} aria-label="Prompt"></textarea>
      <div class="row">
        <span class="grow small muted">Enter to send · Shift+Enter for a new line · {chosen.length} seat{chosen.length === 1 ? "" : "s"}</span>
        <MicButton onText={(t) => (draft.text = joinText(draft.text, t))} />
        <button class="primary" onclick={send} disabled={draft.sending || !draft.text.trim() || chosen.length === 0}>Send</button>
      </div>
    </div>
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
  .pc { float: right; margin-left: 6px; }
  .hov { opacity: 0; }
  .prompt:hover .hov, .hov:focus-within { opacity: 1; }
  @media (hover: none) { .hov { opacity: 0.7; } }
</style>
