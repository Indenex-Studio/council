<script lang="ts">
  // One model's answer: header (seat, account, state, time), body, actions.
  import { api, type Message, type BackendKind } from "./api.svelte";
  import { chat, fmtSecs, statusLabel } from "./chat.svelte";
  import BackendMark from "./BackendMark.svelte";
  import Markdown from "./Markdown.svelte";
  import { codeBlocks } from "./markdown";
  import { artifacts } from "./artifacts.svelte";
  import { parkMessage, saveMessage } from "./knowledge";

  let { m, kind, account, compact = false, retry = true, ready = true, projectId = null, chatId = null, generation = 0 }: { m: Message; kind: BackendKind; account: string; compact?: boolean; retry?: boolean; ready?: boolean; projectId?: string | null; chatId?: string | null; generation?: number } = $props();
  let saved = $state(false);
  let parked = $state(false);
  async function park() {
    if (!ready || !projectId || !chatId) return;
    try {
      await parkMessage(projectId, text, { kind: "chat", id: chatId, item: m.id }, generation);
      parked = true;
    } catch (e) {
      chat.error = String(e);
    }
  }
  async function save() {
    if (!ready || !projectId) return;
    try {
      await saveMessage(projectId, text, m.speaker === "summary" ? "summary" : "note", "chat", chatId, generation);
      saved = true;
    } catch (e) {
      chat.error = String(e);
    }
  }

  const running = $derived(m.status === "running");
  const text = $derived(running ? (chat.live[m.id] ?? "") : m.text);
  const elapsed = $derived(running ? chat.now - m.created_at : (m.elapsed_ms ?? 0));
  let copied = $state(false);
  let menu = $state(false);
  const blocks = $derived(running || !/(?:```|~~~)/.test(text) ? [] : codeBlocks(text));

  const kindOf = (lang: string): { kind: "html" | "md" | "code" | "svg" | "mermaid" | "csv"; lang: string | null } => {
    const l = lang.toLowerCase();
    if (["html", "htm"].includes(l)) return { kind: "html", lang: null };
    if (l === "svg") return { kind: "svg", lang: null };
    if (["mermaid", "mmd"].includes(l)) return { kind: "mermaid", lang: null };
    if (l === "csv") return { kind: "csv", lang: null };
    if (["md", "markdown"].includes(l)) return { kind: "md", lang: null };
    return { kind: "code", lang: l || null };
  };
  async function openAs(i: number | null) {
    menu = false;
    try {
      if (i === null) {
        const first = text.split("\n").find((l) => l.trim())?.replace(/^#+\s*/, "").slice(0, 80) || "Reply";
        await artifacts.create(`${m.label}: ${first}`, "md", null, text, m.id);
      } else {
        const b = blocks[i];
        const k = kindOf(b.lang);
        await artifacts.create(`${m.label}: ${b.lang || "code"} ${blocks.length > 1 ? `#${i + 1}` : ""}`.trim(), k.kind, k.lang, b.code, m.id);
      }
    } catch (e) {
      chat.error = String(e);
    }
  }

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
    {#if m.seat_id || running}
      <span class="state small {m.status}">
        {#if running}<span class="pulse" aria-hidden="true"></span>{/if}{statusLabel[m.status] ?? m.status}
      </span>
      <span class="small muted time">{fmtSecs(elapsed)}</span>
    {/if}
  </header>

  <div class="body">
    {#if text}
      <Markdown streaming={running} {text} {projectId} />
    {:else if running}
      <p class="muted small">{chat.activity[m.id] ? `Working: ${chat.activity[m.id]}` : "Thinking…"}</p>
    {/if}
    {#if m.error && !running}
      <div class="error-box small">
        {#if m.status === "usage_limit"}<strong>{account} has hit its usage limit.</strong> Try another account, or wait for it to reset.<br />{/if}
        {#if m.status === "not_signed_in"}<strong>{account} is signed out.</strong> Sign in again from a terminal (see Settings → Accounts).<br />{/if}
        {m.error}
      </div>
    {/if}
  </div>

  <footer class="row small">
    {#if running}
      <button class="ghost" onclick={() => chat.run(() => api.replyStop(m.id, projectId, generation))} disabled={!ready}>Stop</button>
    {:else}
      <button class="ghost" onclick={copy} disabled={!text}>{copied ? "Copied" : "Copy"}</button>
      {#if ready && retry}<button class="ghost" onclick={() => chat.retry(m.id)}>Retry</button>{/if}
      {#if ready && projectId && text}<button class="ghost" onclick={save} disabled={saved} title="Save this reply to the project's Knowledge">{saved ? "Saved to Knowledge" : "Save to Knowledge"}</button>{/if}
      {#if ready && projectId && chatId && text}<button class="ghost" onclick={park} disabled={parked} title="Put this on the project's parking lot">{parked ? "Parked" : "Park"}</button>{/if}
      {#if ready && text}
        <span class="menu-wrap">
          <button class="ghost" onclick={() => (blocks.length ? (menu = !menu) : openAs(null))} aria-expanded={menu}>Open as artifact{blocks.length ? " ▾" : ""}</button>
          {#if menu}
            <div class="menu card" role="menu">
              {#each blocks as b, i (i)}
                <button class="ghost" role="menuitem" onclick={() => openAs(i)}>{b.lang || "code"} block{blocks.length > 1 ? ` ${i + 1}` : ""} <span class="muted">· {b.code.split("\n").length - 1} lines</span></button>
              {/each}
              <button class="ghost" role="menuitem" onclick={() => openAs(null)}>Whole reply as a document</button>
            </div>
          {/if}
        </span>
      {/if}
    {/if}
  </footer>
</article>

<style>
  .reply { background: var(--surface); border: 1px solid var(--border); border-radius: 12px; display: flex; flex-direction: column; min-width: 0; }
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
  .body { padding: 10px 16px 12px; flex: 1; overflow: auto; }
  .compact .body { max-height: none; }
  footer { padding: 2px 6px 6px; gap: 2px; }
  footer button { padding: 2px 8px; }
  .error-box { margin-top: 8px; }
  .menu-wrap { position: relative; }
  .menu { position: absolute; bottom: 100%; left: 0; z-index: 10; display: flex; flex-direction: column; padding: 4px; min-width: 220px; box-shadow: 0 6px 20px rgba(0,0,0,0.15); }
  .menu button { text-align: left; border: none; padding: 5px 8px; }
</style>
