<script lang="ts">
  import { onMount } from "svelte";
  import { grantScope } from "./grantScope";
  import { api, type PermissionGrant as Grant, type Project, type Thread } from "./api.svelte";

  type Op = Grant["operation"];
  let projects = $state<Project[]>([]);
  let grants = $state<Grant[]>([]);
  let threads = $state<Thread[]>([]);
  let projectId = $state("");
  let threadId = $state("");
  let project = $derived(projects.find(p => p.id === projectId));
  let thread = $derived(threads.find(t => t.id === threadId));
  let op = $state<Op | "preset">("read");
  let target = $state("");
  let exact = $state("");
  let persistent = $state(false);
  let hours = $state(1);
  let busy = $state(true);
  let error = $state("");
  let message = $state("");
  let coordinator = $state<Grant["scope"] | null>(null);
  let scope = $derived(grantScope(projectId, threadId, thread, coordinator));
  let worker = $derived(scope.role === "worker" && thread?.profile !== "read_only" && !thread?.visual);
  let options = $derived<Op[]>(worker ? thread?.backend === "codex" ? ["read", "build", "test", "stage", "commit", "branch", "server", "github"] : ["read", "edit", "server", "github", "browse", "download"] : scope.role === "coordinator" ? ["github", "publish"] : ["github"]);
  const commands = "commandExecution";
  const github = ["github_pr_view","github_pr_checks","github_actions_runs","github_actions_logs","github_releases_list"];
  let tools = $derived<Record<Op,string[]>>({
    read: thread?.backend === "claude" ? ["Read"] : [commands],
    edit: ["Edit","Write"], build: [commands], test: [commands], stage: [commands], commit: [commands], branch: [commands],
    server: ["sandbox_server"], github: scope.role === "coordinator" ? [...github,"github_issue_list","github_issue_view","board_list"] : github,
    browse: ["mcp__browser__navigate"], download: ["mcp__browser__download"], publish: ["open_pr"]
  });
  let operations = $derived<Op[]>(op === "preset" ? options.filter(o => !["browse","download","publish"].includes(o) && (o !== "github" || project?.github_repo)) : [op]);
  let canSpecify = $derived(thread?.backend === "codex" && ["build","test","stage","commit","branch","read"].includes(op));

  onMount(() => {
    void Promise.all([api.projectsList(), api.grantsGet()]).then(([p,g]) => {
      projects = p; grants = g;
    }).catch(e => error = String(e)).finally(() => busy = false);
  });

  $effect(() => {
    const id = projectId;
    let active = true;
    threads = []; threadId = ""; op = "github"; coordinator = null;
    if (id) void api.coordinatorGrantScope(id).then(scope => {
      if (active) coordinator = scope;
    }).catch(e => { if (active) error = String(e); });
    if (id) void api.threadsList(id).then(rows => {
      if (active) threads = rows.filter(t => !t.cloud && t.worktree_path?.startsWith("/") && t.kind !== "coordinator");
    }).catch(e => { if (active) error = String(e); });
    return () => { active = false };
  });

  async function save(index?: number) {
    busy = true; error = message = "";
    try {
      const before = $state.snapshot(grants);
      const next = structuredClone(before);
      if (index !== undefined) next[index].revoked = true;
      else {
        if (!scope.workspace) throw Error("Select a local workspace.");
        if (!persistent && !(hours > 0 && Number.isFinite(hours))) throw Error("Enter a positive duration.");
        const expires_ms = persistent ? null : Date.now() + Math.round(hours * 3600000);
        const argv = canSpecify && exact.trim() ? JSON.parse(exact) : [];
        if (!Array.isArray(argv) || !argv.every(a => typeof a === "string") || (exact.trim() && canSpecify && !argv.length)) throw Error("Enter a nonempty JSON array of strings.");
        for (const operation of operations) {
          for (const tool of tools[operation]) {
            if (argv.length && tool === "Read") continue;
            if (tool === "board_list" && !project?.board) continue;
            const value = tool === "board_list" ? project?.board ?? "" : ["github","publish"].includes(operation) ? project?.github_repo ?? "" : ["browse","download"].includes(operation) ? target.trim() : "";
            const row = {scope: $state.snapshot(scope), tool, operation, target: value, argv, persistent, expires_ms, revoked: false};
            if (before.some(g => !g.revoked && (!g.expires_ms || g.expires_ms > Date.now()) && g.tool === tool && g.operation === operation && g.target === value && JSON.stringify(g.scope) === JSON.stringify(row.scope) && JSON.stringify(g.argv) === JSON.stringify(argv))) continue;
            next.push(row);
          }
        }
        if (next.length === before.length) throw Error("These permissions already exist.");
      }
      await api.grantsSet(before, next);
      grants = next;
      message = index === undefined ? "Saved on this computer." : "Revoked.";
    } catch(e) { error = String(e) }
    finally { busy = false }
  }
</script>

<section>
  <strong>Scoped permissions</strong>
  <p class="small muted">Changes here save immediately on this computer. Changes to permissions can pause affected sessions. Review the worktree and resume to apply the new rules. Security settings changes revoke previous grants. Council checks each new approval and GitHub read. Visual work and destructive actions stay with you.</p>
  <div class="row">
    <select aria-label="Permission project" bind:value={projectId}>
      <option value="">Choose project</option>
      {#each projects as p}<option value={p.id}>{p.name}</option>{/each}
    </select>
    {#if project}
      <select aria-label="Role and workspace" bind:value={threadId} onchange={() => {op = "github"; exact = target = ""}}>
        <option value="">Coordinator · {project.repo_path ? "project folder" : "project files"}</option>
        {#each threads as t}<option value={t.id}>{t.kind} #{t.number} · {t.title}</option>{/each}
      </select>
    {/if}
  </div>
  {#if project}
    <p class="small">{scope.device} · {scope.workspace || "No workspace"} · {project.github_repo ?? "No GitHub repository"}</p>
    <div class="row">
      <select aria-label="Operation" bind:value={op} onchange={() => exact = target = ""}>
        {#each options as o}<option value={o}>{o}</option>{/each}
        <option value="preset">Hearthwood preset</option>
      </select>
      {#if op === "browse" || op === "download"}
        <input aria-label="Allowed destination" bind:value={target} placeholder={op === "browse" ? "docs.example.org" : "Exact https:// download URL"} />
      {:else if canSpecify}
        <input aria-label="Optional exact argv" bind:value={exact} placeholder={'Optional exact argv, e.g. ["cargo","test"]'} />
      {/if}
    </div>
    <p class="small muted">{operations.map(o => o + " (" + tools[o].join(", ") + ")").join(" · ")}</p>
    {#if thread?.backend === "claude"}<p class="small muted">Claude shell requests need your approval because Council cannot verify the shell’s current directory.</p>{/if}
    {#if op === "preset" || op === "server"}<p class="small muted">Local workers can serve one static HTML fixture on loopback for up to five minutes. Builds and tests execute repository code.</p>{/if}
    {#if op === "browse" || op === "download"}<p class="small muted">Requires an enabled browser MCP server, project coordinator approvals and an exact entry in Allowed websites. Download URLs must be HTTPS with a plain file path.</p>{/if}
    <div class="row">
      <label><input type="checkbox" bind:checked={persistent} /> Persistent</label>
      {#if !persistent}<label>Hours <input type="number" min="0.01" step="any" bind:value={hours} /></label>{/if}
      <button disabled={busy || !scope.workspace || !options.length || (op !== "preset" && !options.includes(op))} onclick={() => save()}>Grant now</button>
    </div>
  {/if}
  {#if error}<p role="alert">{error}</p>{/if}
  {#if message}<p role="status">{message}</p>{/if}
  {#each grants as g,i}
    {#if !projectId || g.scope.project === projectId}
      <div class="entry small">
        <span>{projects.find(p => p.id === g.scope.project)?.name ?? g.scope.project} · {g.scope.role} · {g.scope.device} · {g.scope.workspace}<br/>
          <b>{g.operation}</b> · {g.tool} {g.target} {g.argv.length ? JSON.stringify(g.argv) : ""} · {g.revoked ? "Revoked" : g.tool === "Bash" ? "Inactive · owner approval required" : g.expires_ms ? new Date(g.expires_ms).toLocaleString() : "Persistent"}
        </span>
        {#if !g.revoked}<button disabled={busy} onclick={() => save(i)}>Revoke</button>{/if}
      </div>
    {/if}
  {/each}
</section>

<style>
  section { grid-column: 1 / -1; min-width: 0; overflow-wrap: anywhere; }
  .row, .entry { display: flex; gap: .7rem; align-items: center; flex-wrap: wrap; margin-block: .6rem; }
  .entry { justify-content: space-between; border-top: 1px solid var(--border); padding-top: .6rem; }
  select, input { max-width: 100%; }
  input[type="number"] { width: 5rem; }
  input:not([type]) { flex: 1; }
</style>
