<!-- Why the chat is quiet: no account can take the coordinator's next turn. Says when that ends and that work goes on. -->
<script lang="ts">
  import { projects } from "../../lib/projects.svelte";
  import { webFinished, webSessionOf } from "../../lib/webSession";

  let { projectId, until, paused, now, assistant = false }: { projectId: string; assistant?: boolean; until: number | null; paused: boolean; now: number } = $props();

  const workers = $derived(projects.listed(projectId).filter(t => t.kind === "worker"));
  const quiet = $derived(workers.filter(t => webSessionOf(t)?.state === "quiet").length);
  const count = (...status: string[]) => workers.filter(t => status.includes(t.status) && !webFinished(t)).length;
  const counts = $derived([
    [count("starting", "working", "cloud_pending") - quiet, "running"],
    [quiet, "gone quiet"],
    [count("queued"), "queued"],
    [count("waiting_for_you"), "waiting for you"],
  ].filter(([n]) => n).map(([n, what]) => `${n} ${what}`).join(", "));
  const back = $derived.by(() => {
    if (!until) return "as soon as an account has usage again";
    const at = new Date(until);
    const time = at.toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
    if (at.toDateString() === new Date(now).toDateString()) return `around ${time}`;
    return `on ${at.toLocaleDateString(undefined, { weekday: "short", day: "numeric", month: "short" })} around ${time}`;
  });
</script>

<div class="out" role="status">
  <strong>The {assistant ? "assistant" : "coordinator"} is out of usage</strong>
  {#if paused}
    <span>This project is paused. The coordinator comes back once you resume it and an account has usage again{until ? `, ${back}` : ""}.</span>
  {:else}
    <span>It comes back by itself {back}. No other account can take over right now.</span>
  {/if}
  {#if !assistant}<span class="muted">{counts ? `Workers: ${counts}.${paused ? "" : " They go on without it."}` : "No worker is running."}</span>{/if}
</div>

<style>
  .out {
    flex: none;
    width: var(--measure);
    margin-block: 8px;
    padding: 10px 14px;
    display: grid;
    gap: 2px;
    border: 1px solid color-mix(in srgb, var(--warn) 45%, var(--border));
    border-radius: 12px;
    background: color-mix(in srgb, var(--warn) 9%, var(--bg));
  }
</style>
