<script lang="ts">
  import type { Project, Thread } from "./api.svelte";
  import { projects } from "./projects.svelte";
  import { app } from "./state.svelte";
  import ReviewDashboard from "../views/ReviewDashboard.svelte";
  import WorkspaceTimeline from "../views/WorkspaceTimeline.svelte";

  let { project, section }: { project: Project; section: "review" | "map" | "timeline" | "inbox" } = $props();
  const threads = $derived(projects.listed(project.id));
  const byId = $derived(new Map(threads.map(t => [t.id, t])));
  function open(t: Thread) {
    app.view = { kind: "thread", id: t.id, projectId: project.id };
  }
</script>

{#if section === "review"}
  <ReviewDashboard {project} />
{:else if section === "timeline" || section === "inbox"}
  <WorkspaceTimeline {project} tab={section === "inbox" ? "inbox" : "activity"} />
{:else}
  <div class="page">
    <h1>Worker map</h1>
    <p class="muted">{project.name}</p>
    {#if projects.error}<p role="alert">{projects.error}</p>{/if}
    {#each threads as t (t.id)}
      {@const owner = byId.get(projects.reviewOf.get(t.id) ?? "")}
      <div class="entry">
        {#if owner}
          <button onclick={() => open(owner)}>#{owner.number} {owner.title}</button>
          <span>→ Reviewed by</span>
        {/if}
        <button onclick={() => open(t)}>
          #{t.number} {t.title}
          <small>{t.status.replaceAll("_", " ")}{t.last_activity ? " · " + t.last_activity : ""}</small>
        </button>
      </div>
    {:else}
      {#if !projects.error}<p>No threads in this project.</p>{/if}
    {/each}
  </div>
{/if}

<style>
  .page { max-width: 820px; margin: auto; overflow: auto; height: 100%; overflow-wrap: anywhere; }
  .entry { display: flex; gap: 8px; align-items: center; flex-wrap: wrap; margin-block: 10px; }
  button { display: grid; text-align: left; padding: 14px; width: 100%; flex: 1 1 180px; background: var(--surface); white-space: normal; overflow-wrap: anywhere; }
  small { color: var(--muted); }
</style>
