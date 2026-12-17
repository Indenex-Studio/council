<script lang="ts">
  // One model's answer: header (seat, account, state, time), body, actions.
  import { api, type Message, type BackendKind } from "./api";
  import { chat, fmtSecs, statusLabel } from "./chat.svelte";
  import BackendMark from "./BackendMark.svelte";
  import Markdown from "./Markdown.svelte";

  let { m, kind, account, compact = false, retry = true }: { m: Message; kind: BackendKind; account: string; compact?: boolean; retry?: boolean } = $props();

  const running = $derived(m.status === "running");
  const text = $derived(running ? (chat.live[m.id] ?? "") : m.text);
  const elapsed = $derived(running ? chat.now - m.created_at : (m.elapsed_ms ?? 0));
  let copied = $state(false);

  async function copy() {
    await navigator.clipboard?.writeText(text);
    copied = true;
    setTimeout(() => (copied = false), 1200);
  }
</script>

<article class="reply" class:compact class:bad={!running && m.status !== "done"}>
  <header class="row">
    <BackendMark {kind} size={16} />
    <strong class="name">{m.label}</strong>
    {#if m.speaker === "summary"}<span class="chip">Summary</span>{/if}
    {#if !compact}<span class="small muted acct" title="Account">{account}</span>{/if}
    <span class="grow"></span>
    <span class="state small {m.status}">
      {#if running}<span class="pulse" aria-hidden="true"></span>{/if}{statusLabel[m.status] ?? m.status}
    </span>
    <span class="small muted time">{fmtSecs(elapsed)}</span>
  </header>

  <div class="body">
    {#if text}
      <Markdown {text} />
    {:else if running}
      <p class="muted small">{chat.activity[m.id] ? `Working: ${chat.activity[m.id]}` : "Thinking…"}</p>
    {/if}
    {#if m.error && !running}
      <div class="error-box small">
        {#if m.status === "usage_limit"}<strong>{account} has hit its usage limit.</strong> Try another account, or wait for it to reset.<br />{/if}
        {#if m.status === "not_signed_in"}<strong>{account} is signed out.</strong> Sign in again from a terminal (see Check setup).<br />{/if}
        {m.error}
      </div>
    {/if}
  </div>

  <footer class="row small">
    {#if running}
      <button class="ghost" onclick={() => chat.run(() => api.replyStop(m.id))}>Stop</button>
    {:else}
      <button class="ghost" onclick={copy} disabled={!text}>{copied ? "Copied" : "Copy"}</button>
      {#if retry}<button class="ghost" onclick={() => chat.run(() => api.replyRetry(m.id))}>Retry</button>{/if}
    {/if}
  </footer>
</article>

<style>
  .reply { background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius); display: flex; flex-direction: column; min-width: 0; }
  .reply.bad { border-color: color-mix(in srgb, var(--bad) 40%, var(--border)); }
  header { padding: 8px 12px; border-bottom: 1px solid var(--border); gap: 6px; }
  .name { white-space: nowrap; }
  .acct { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .chip { font-size: 11px; border: 1px solid var(--border); border-radius: 999px; padding: 0 6px; color: var(--muted); }
  .state { display: inline-flex; align-items: center; gap: 5px; color: var(--muted); white-space: nowrap; }
  .state.failed, .state.usage_limit, .state.not_signed_in, .state.timed_out { color: var(--bad); }
  .state.done { color: var(--ok); }
  .time { min-width: 52px; text-align: right; font-variant-numeric: tabular-nums; }
  .pulse { width: 7px; height: 7px; border-radius: 50%; background: var(--accent); animation: pulse 1s ease-in-out infinite; }
  @keyframes pulse { 50% { opacity: 0.3; } }
  .body { padding: 10px 12px; flex: 1; overflow: auto; }
  .compact .body { max-height: none; }
  footer { padding: 2px 6px 6px; gap: 2px; }
  footer button { padding: 2px 8px; }
  .error-box { margin-top: 8px; }
</style>
