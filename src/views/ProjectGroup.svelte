<script lang="ts">
  // A project's group chat: the same timeline and controls as an Ask group chat.
  import { untrack } from "svelte";
  import { chat } from "../lib/chat.svelte";
  import GroupChat from "./GroupChat.svelte";

  let { chatId }: { chatId: string } = $props();
  $effect(() => {
    const id = chatId;
    untrack(() => void chat.open(id));
  });
</script>

{#if chat.view?.chat.id === chatId && chat.view.chat.kind === "group"}
  {#key chatId}<GroupChat />{/key}
{:else}
  <div class="page small muted">{chat.error || "Loading…"}</div>
{/if}
