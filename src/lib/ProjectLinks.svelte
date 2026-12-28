<script lang="ts">
  import type { Component } from "svelte";
  import type { Project, Thread } from "./api.svelte";
  import { projects } from "./projects.svelte";
  import { isReviewer } from "./reviewers";
  import { app } from "./state.svelte";

  let { project, section }: { project: Project; section: "review" | "map" | "timeline" | "inbox" } = $props();

  // Optional at build time so the shell can land independently of T620 and T621.
  const views = import.meta.glob<Component<{ project: Project }>>(
    ["../views/ReviewDashboard.svelte", "../views/WorkspaceTimeline.svelte"],
    { eager: true, import: "default" },
  );
  const Panel = $derived(section === "review" ? views["../views/ReviewDashboard.svelte"] :
    section === "timeline" ? views["../views/WorkspaceTimeline.svelte"] : undefined);
  const labels = { review: "Review threads", map: "Worker map", timeline: "Thread timeline", inbox: "Decision inbox" };
  const all = $derived(projects.listed(project.id));
  const byId = $derived(new Map(all.map(t => [t.id, t])));
  const threads = $derived.by(() => {
    if (section === "review") return all.filter(isReviewer);
    if (section === "inbox") return all.filter(t => t.status === "waiting_for_you");
    if (section === "timeline") return [...all].sort((a,b) => (b.updated_at ?? 0) - (a.updated_at ?? 0));
    return all;
  });
  const decisions = $derived(projects.openDecisions.filter(d => d.project_id === project.id && d.answer == null));
  function open(t: Thread) {
    app.view = { kind: "thread", id: t.id, projectId: project.id };
  }
</script>

{#if Panel}
  <Panel {project} />
{:else}
  <div class="page">
    <h1>{labels[section]}</h1>
    <p class="muted">{project.name}</p>
    {#if projects.error}<p role="alert">{projects.error}</p>{/if}
    {#if section === "inbox"}
      {#each decisions as d (d.id)}
        <button onclick={() => app.view = { kind: "project", id: project.id, section: "chat" }}>
          <small>{d.asked_by} · Open project chat</small>{d.question}
        </button>
      {/each}
    {/if}
    {#each threads as t (t.id)}
      {@const owner = byId.get(projects.reviewOf.get(t.id) ?? "")}
      <div class="entry">
        {#if section === "map" && owner}
          <button onclick={() => open(owner)}>#{owner.number} {owner.title}</button>
          <span>→ Reviewed by</span>
        {/if}
        <button onclick={() => open(t)}>
          {#if section === "timeline" && t.updated_at != null}<small>{new Date(t.updated_at).toLocaleString()}</small>{/if}
          #{t.number} {t.title}
          <small>{t.status.replaceAll("_", " ")}{t.last_activity ? " · " + t.last_activity : ""}</small>
        </button>
      </div>
    {:else}
      {#if !projects.error && (section !== "inbox" || !decisions.length)}
        <p>{section === "inbox" ? "No open decisions or waiting threads." : section === "review" ? "No review threads in this project." : "No threads in this project."}</p>
      {/if}
    {/each}
  </div>
{/if}

<style>
  .page { max-width: 820px; margin: auto; overflow: auto; height: 100%; overflow-wrap: anywhere; }
  .entry { display: flex; gap: 8px; align-items: center; flex-wrap: wrap; margin-block: 10px; }
  button { display: grid; text-align: left; padding: 14px; width: 100%; flex: 1 1 180px; background: var(--surface); white-space: normal; overflow-wrap: anywhere; }
  small { color: var(--muted); }
</style>
