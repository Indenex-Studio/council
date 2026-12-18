<script lang="ts">
  import { app } from "../lib/state.svelte";
  import { projects, statusInfo } from "../lib/projects.svelte";
  import type { Project } from "../lib/api.svelte";
  import BackendMark from "../lib/BackendMark.svelte";
  import Markdown from "../lib/Markdown.svelte";

  let { project }: { project: Project } = $props();
  const threads = $derived(projects.threads[project.id] ?? []);
</script>

<div class="page">
  <div class="row">
    <h1 class="grow">{project.name}</h1>
    <button class="primary" onclick={() => (app.view = { kind: "project", id: project.id, section: "new_thread" })}>New thread</button>
  </div>
  <p class="small muted">
    {project.repo_path ? `Repo ${project.repo_path} · base ${project.base_branch}` : "No git repo: workers get scratch folders."}
    {project.github_repo ? ` · GitHub ${project.github_repo}` : ""}
  </p>

  <div class="card chatsoon">
    <strong>Project chat</strong>
    <p class="small muted">The coordinator arrives in milestone 6: you'll describe what you want here, and it splits the work into threads and runs the workers for you. For now, start threads by hand.</p>
  </div>

  {#if project.instructions.trim()}
    <h2>Instructions</h2>
    <div class="card"><Markdown text={project.instructions} /></div>
  {/if}

  <h2>Threads</h2>
  {#each threads as t (t.id)}
    <button class="ghost trow row" onclick={() => (app.view = { kind: "thread", id: t.id, projectId: project.id })}>
      <span class="dot {statusInfo[t.status]?.dot}"></span>
      <BackendMark kind={t.backend} size={14} />
      <span class="grow name">{t.number}. {t.title}</span>
      <span class="small muted">{statusInfo[t.status]?.label}</span>
    </button>
  {:else}
    <p class="small muted">No threads yet.</p>
  {/each}
</div>

<style>
  .chatsoon { margin-top: 12px; }
  .chatsoon p { margin: 4px 0 0; }
  .trow { width: 100%; text-align: left; border: 1px solid var(--border); border-radius: 8px; padding: 8px 10px; margin-bottom: 6px; }
  .name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
</style>
