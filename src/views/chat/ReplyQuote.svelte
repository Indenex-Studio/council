<script lang="ts">
  // The message another one answers: above the composer, and on top of the sent reply.
  import type { ReplyTo } from "../../lib/api.svelte";
  import ChatIcon from "./ChatIcon.svelte";
  let { reply, onOpen, onCancel }: { reply: ReplyTo; onOpen: (id: string) => void; onCancel?: () => void } = $props();
  const line = $derived(reply.text.replace(/\*\*|__|`+|^\s*(?:#+|>|[-*])\s+/gm, "").replace(/\s+/g, " ").trim() || "Picture");
</script>

<div class="reply-quote" role="group" aria-label={onCancel ? "Replying to" : "In reply to"}>
  <button type="button" class="ghost open" onclick={() => onOpen(reply.id)} title="Show this message">
    <ChatIcon name="reply" size={15} />
    <span class="line"><b>{reply.from}</b> {line}</span>
  </button>
  {#if onCancel}<button type="button" class="ghost cancel" onclick={onCancel} aria-label="Cancel the reply" title="Cancel the reply (Esc)"><ChatIcon name="close" size={15} /></button>{/if}
</div>

<style>
  .reply-quote { display: flex; align-items: center; gap: 4px; min-width: 0; border-left: 3px solid var(--accent); border-radius: 4px; background: color-mix(in srgb, var(--accent) 7%, transparent); }
  .reply-quote button { display: flex; align-items: center; gap: 6px; min-height: 32px; }
  .reply-quote button :global(svg) { flex: none; }
  .reply-quote .open { flex: 1; min-width: 0; justify-content: flex-start; padding: 3px 9px; color: var(--muted); font-weight: 500; text-align: left; }
  .line { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .line b { color: var(--text); margin-right: 5px; }
  .reply-quote .cancel { flex: none; padding: 3px 9px; color: var(--muted); }
  @container project-chat (max-width: 720px) { .reply-quote button { min-height: 40px; } }
</style>
