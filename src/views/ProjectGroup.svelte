<script lang="ts">
  // A project's group chat: the same timeline and controls as an Ask group chat.
  import { untrack } from "svelte";
  import { onForget } from "../lib/historyCache";
  import { app } from "../lib/state.svelte";
  import { chat } from "../lib/chat.svelte";
  import GroupChat from "./GroupChat.svelte";

  let { chatId }: { chatId: string } = $props();
  const projectId = $derived(app.view.kind === "project" ? app.view.id : null);
  $effect(() => {
    const id = chatId;
    const project = projectId;
    if (!project) return;
    untrack(() => void chat.open(id, project));
    return onForget(removal => {
      const route = app.view;
      if (route.kind !== "project" || route.id !== project || route.section !== "group" || route.chat !== id) return;
      if (removal?.kind === "chat" && removal.id === id) app.view = { kind: "project", id: project, section: "chat" };
    });
  });
</script>

{#if projectId && chat.view?.chat.id === chatId && chat.view.chat.project_id === projectId && chat.view.chat.kind === "group"}
  {#key projectId + ":" + chatId + ":" + chat.view.chat.association_generation}<GroupChat />{/key}
{:else}
  <div class="page small muted">{chat.error || "Loading…"} {#if chat.verificationFailed}<button onclick={() => chat.verifyAgain()}>Retry</button>{/if}</div>
{/if}
