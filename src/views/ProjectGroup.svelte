<script lang="ts">
  // A project's group chat: the same timeline and controls as an Ask group chat.
  import { chat } from "../lib/chat.svelte";
  import GroupChat from "./GroupChat.svelte";

  let { chatId }: { chatId: string } = $props();
  $effect(() => {
    if (chat.view?.chat.id !== chatId) void chat.open(chatId);
  });
</script>

{#if chat.view?.chat.id === chatId && chat.view.chat.kind === "group"}
  <GroupChat />
{:else}
  <div class="page small muted">Loading…</div>
{/if}
