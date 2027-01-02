<script lang="ts">
  import { ask } from "../lib/ask";
  import { designEnabled } from "../lib/design/enabled.svelte";
  import { autoClear } from "../lib/flash.svelte";
  // (`edited` is set by the first input event in the form, so a slow load never overwrites typing.)
  import { app } from "../lib/state.svelte";
  import { projects } from "../lib/projects.svelte";
  import { isRemote, api, type Project, type ProjectInput } from "../lib/api.svelte";
  import BackendMark from "../lib/BackendMark.svelte";
  import RoutingDialog from "../lib/RoutingDialog.svelte";

  let { project = null }: { project?: Project | null } = $props();

  // svelte-ignore state_referenced_locally
  const start = project;
  let f = $state<ProjectInput>({
    name: start?.name ?? "",
    short: start?.short ?? "",
    instructions: start?.instructions ?? "",
    repo_path: start?.repo_path ?? "",
    base_branch: start?.base_branch ?? "",
    github_repo: start?.github_repo ?? "",
    coordinator_backend: start?.coordinator_backend ?? "claude",
    coordinator_account_id: start?.coordinator_account_id ?? null,
    default_worker_accounts: [...(start?.default_worker_accounts ?? [])],
    coordinator_prompt: start?.coordinator_prompt ?? "",
    coordinator_rules: start?.coordinator_rules ?? "",
    reviewer_account_id: start?.reviewer_account_id ?? null,
    both_reply: start?.both_reply ?? false,
    board: start?.board ?? "",
    worker_tools: structuredClone($state.snapshot(start?.worker_tools) ?? { mcp_off: [], account_connectors: false, codex_browser: true, codex_computer_use: false, coordinator_approves: false, repo_settings: true, cloud_default: true, claude_cloud_default: false, codex_cloud_env: "", knowledge_paths: [], player_reports: { enabled: false, title_prefix: "", label: "", at_once: 2, per_day: 10, merge_without_asking: false } }),
  });
  // The project as saved now (the list in memory may be older), before the user edits anything.
  let edited = false;
  $effect(() => {
    if (!start) return;
    void api.projectGet(start.id).then((p) => {
      if (edited) return;
      const fresh = p as unknown as Record<string, unknown>;
      const target = f as unknown as Record<string, unknown>;
      for (const k of Object.keys(target)) if (k in fresh) target[k] = structuredClone(fresh[k] as object);
    });
  });
  function toggleTool(name: string) {
    const off = f.worker_tools.mcp_off;
    f.worker_tools.mcp_off = off.includes(name) ? off.filter((x) => x !== name) : [...off, name];
  }
  let repoNote = $state<string | null>(null);
  let repoErr = $state<string | null>(null);
  let err = $state<string | null>(null);
  autoClear(() => err, () => (err = null));
  let saving = $state(false);

  // Suggest a short code from the name (new projects only).
  $effect(() => {
    if (!start && f.name && !touchedShort) f.short = f.name.toLowerCase().replace(/[^a-z0-9]/g, "").slice(0, 6);
  });
  let touchedShort = $state(false);

  async function checkRepo() {
    repoNote = repoErr = null;
    if (!f.repo_path?.trim()) return;
    try {
      repoNote = await api.repoCheck(f.repo_path);
    } catch (e) {
      repoErr = String(e);
    }
  }
  let cloning = $state(false);
  async function cloneRepo() {
    cloning = true;
    try {
      f.repo_path = await api.repoClone(f.repo_path ?? "", f.github_repo ?? "", f.base_branch ?? "");
      await checkRepo();
    } catch (e) {
      repoErr = String(e);
    } finally {
      cloning = false;
    }
  }
  function toggleWorker(id: string) {
    f.default_worker_accounts = f.default_worker_accounts.includes(id) ? f.default_worker_accounts.filter((x) => x !== id) : [...f.default_worker_accounts, id];
  }
  let boards = $state<{ number: number; title: string; owner: string; items: number }[]>([]);
  let boardErr = $state<string | null>(null);
  async function findBoards() {
    boardErr = null;
    try {
      boards = await api.githubBoards((f.github_repo ?? "").split("/")[0]);
      if (!boards.length) boardErr = "No boards found for that owner.";
    } catch (e) {
      boardErr = String(e);
    }
  }
  async function save() {
    err = null;
    saving = true;
    try {
      const input = $state.snapshot(f) as ProjectInput;
      const p = start ? await api.projectUpdate(start.id, input) : await api.projectCreate(input);
      await projects.load();
      app.view = { kind: "project", id: p.id, section: start ? "settings" : "chat" };
    } catch (e) {
      err = String(e);
    } finally {
      saving = false;
    }
  }
  async function remove() {
    if (!start || !await ask(`Delete the project “${start.name}”?`, {
      ok: "Delete project", danger: true, detail: "Its files folder and artifacts in Council are deleted. Your repository and branches are not touched.",
    })) return;
    try {
      const warning = await api.projectDelete(start.id);
      if (warning) app.error = warning;
      await projects.load();
      app.view = { kind: "ask" };
    } catch (e) {
      err = String(e);
    }
  }
</script>

<div class="page">
  <h1>{start ? "Project settings" : "New project"}</h1>
  {#if project}<RoutingDialog projectId={project.id} label="Project model routing" />{/if}
  <p class="muted small">A project has standing instructions, a shared files folder, and optionally a git repository. Each worker gets its own worktree and branch in that repository.</p>

  <div class="grid" oninput={() => (edited = true)} onchange={() => (edited = true)}>
    <label for="pn">Name</label>
    <input id="pn" type="text" bind:value={f.name} placeholder="e.g. Hearthwood" />
    <label for="ps">Short code<span class="small muted block">Goes into branch names, like claude/<b>{f.short || "hw"}</b>-t3-fix-login</span></label>
    <input id="ps" type="text" class="narrow mono" bind:value={f.short} oninput={() => (touchedShort = true)} />
    <label for="pi">Instructions<span class="small muted block">Shown to every chat, coordinator and worker in this project.</span></label>
    <textarea id="pi" rows="6" bind:value={f.instructions} placeholder="House rules, tech stack, what to avoid…"></textarea>
    <label for="pr">Git repository<span class="small muted block">Optional. A local checkout; or fill in the GitHub repo below and clone it. Without one, workers get a scratch folder and there's no Changes tab.</span></label>
    <div>
      <input id="pr" type="text" class="mono" bind:value={f.repo_path} placeholder="~/Hearthwood" onblur={checkRepo} />
      {#if repoNote}<div class="small ok-text">✓ {repoNote}</div>{/if}
      {#if repoErr}<div class="small bad-text">{repoErr}</div>{/if}
      {#if (repoErr || !f.repo_path?.trim()) && f.github_repo?.trim() && !isRemote}
        <div class="small row"><button class="small" onclick={cloneRepo} disabled={cloning}>{cloning ? "Cloning…" : `Clone ${f.github_repo.trim()} from GitHub`}</button><span class="muted">{f.repo_path?.trim() ? "Into this folder (it must be empty or not exist yet)." : `Into ~/Council/${f.github_repo.trim().split("/").pop()}, or type a folder first.`} Uses your gh sign-in.</span></div>
      {/if}
    </div>
    <label for="pb">Base branch<span class="small muted block">New worker branches start here. Empty = the repo's current branch.</span></label>
    <input id="pb" type="text" class="narrow mono" bind:value={f.base_branch} placeholder="main" />
    <label for="pg">GitHub repo<span class="small muted block">Optional, owner/repo. For issues, PRs, cloud workers, and cloning the repo.</span></label>
    <input id="pg" type="text" class="mono" bind:value={f.github_repo} placeholder="Indenex-Studio/Hearthwood" />
    <label for="pbd">GitHub board<span class="small muted block">Optional, owner/number, shown as the project's Board.</span></label>
    <div>
      <div class="row"><input id="pbd" type="text" class="narrow2 mono" bind:value={f.board} placeholder="Indenex-Studio/1" /><button class="ghost small" onclick={findBoards} disabled={!f.github_repo}>Find boards</button></div>
      {#each boards as b (b.number)}<button class="ghost small brow" onclick={() => { f.board = `${b.owner}/${b.number}`; boards = []; }}>{b.owner}/{b.number} · {b.title} · {b.items} items</button>{/each}
      {#if boardErr}<div class="small bad-text">{boardErr}</div>{/if}
    </div>
    <span>Default worker accounts<span class="small muted block">New workers, reviews and fresh sessions use these first. Another account of the same provider steps in only when none of these can take the work, for example without usage left.</span></span>
    <div class="accts">
      {#each app.accounts as a (a.id)}
        <label class="check"><input type="checkbox" checked={f.default_worker_accounts.includes(a.id)} onchange={() => toggleWorker(a.id)} /><BackendMark kind={a.kind} size={14} /> {a.name}</label>
      {/each}
    </div>
    <span>Worker tools<span class="small muted block">On top of each worker's permission profile.</span></span>
    <div class="accts">
      {#each app.settings?.mcp_servers.filter((m) => m.enabled) ?? [] as m (m.name)}
        <label class="check"><input type="checkbox" checked={!f.worker_tools.mcp_off.includes(m.name)} onchange={() => toggleTool(m.name)} /> {m.name}</label>
      {:else}
        <span class="small muted">No shared tools yet. Add your MCP servers (Blender, Gaea…) in Settings → Rules and tools.</span>
      {/each}
      <label class="check top"><input type="checkbox" bind:checked={f.worker_tools.claude_cloud_default} /> <span>Claude workers run on Claude Code on the web by default <span class="small muted block">Requires GitHub features, a linked repo and a signed-in Claude account with cloud access. The task, project instructions and house rules go to Claude. Council follows pushes and check-ins, and replaces a session that goes silent. Choose local for reviews or graphical work.</span></span></label>
      <label class="check top"><input type="checkbox" bind:checked={f.worker_tools.cloud_default} /> <span>Codex workers run in the cloud by default <span class="small muted block">Codex cloud tasks build and test on OpenAI's machines, not this computer, and push their branch; Council reviews it and opens the PR. Needs the project's GitHub repo and a Codex cloud environment for it (chatgpt.com/codex). Graphical work and anything needing your local apps stays on this computer.</span></span></label>
      <label class="check top"><span class="lbl">Codex cloud environment</span><input type="text" class="narrow" bind:value={f.worker_tools.codex_cloud_env} placeholder="ID, or empty for OpenAI's default" aria-label="Codex cloud environment id" /></label>
      <label class="check top"><span class="lbl">Extra Knowledge folders</span><input type="text" class="narrow" value={f.worker_tools.knowledge_paths.join(", ")} onchange={(e) => (f.worker_tools.knowledge_paths = e.currentTarget.value.split(",").map((x) => x.trim()).filter(Boolean))} placeholder="e.g. tickets, design/notes" aria-label="Extra Knowledge folders" /></label>
      <span class="small muted">Knowledge always indexes the repo's root .md files, docs/ and wiki/. Add other folders here (comma separated, relative to the repo).</span>
      <label class="check"><input type="checkbox" bind:checked={f.worker_tools.codex_browser} /> Codex built-in browser</label>
      <label class="check"><input type="checkbox" bind:checked={f.worker_tools.codex_computer_use} /> Codex computer use <span class="small muted">(controls your whole desktop)</span></label>
      <label class="check"><input type="checkbox" bind:checked={f.worker_tools.account_connectors} /> Account connectors <span class="small muted">(claude.ai: Slack, Docs…; ChatGPT apps: GitHub, Spotify, wallet…; can post, spend or merge)</span></label>
      <label class="check top"><input type="checkbox" bind:checked={f.worker_tools.repo_settings} /> <span>Claude uses the repo's CLAUDE.md, skills and .claude settings <span class="small muted block">For the coordinator and Claude workers. Includes the repo's .claude/settings.json (its hooks and permissions), never your personal ~/.claude settings. Codex always reads AGENTS.md.</span></span></label>
      <label class="check top"><input type="checkbox" bind:checked={f.worker_tools.coordinator_approves} /> <span>Let the coordinator approve workers' routine commands <span class="small muted block">Builds, tests, git commits, your tools. Anything that pushes, deletes, uses the network or needs sudo still asks you, and you can always answer first.</span></span></label>
    </div>
    {#if start}
      <span>Design Studio<span class="small muted block">For projects that make a game.</span></span>
      <div class="accts">
        <label class="check top"><input type="checkbox" checked={designEnabled.on[start.id] ?? false} onchange={(e) => { const box = e.currentTarget; designEnabled.set(start!.id, box.checked).catch((x) => { box.checked = !box.checked; err = String(x); }); }} /> <span>Show the Design tab <span class="small muted block">Design pages, recipes, art, economy studies and decisions, from a folder you import. Applies at once. Turning it off hides the tab and keeps everything.</span></span></label>
      </div>
    {/if}
    <span>Player reports<span class="small muted block">Problems that players or users report as GitHub issues.</span></span>
    <div class="accts">
      <label class="check top"><input type="checkbox" bind:checked={f.worker_tools.player_reports.enabled} /> <span>Start work on new reports automatically <span class="small muted block">Council checks for new reports every minute, the coordinator sorts them, and each real bug gets one cloud worker, crashes and lost progress first. Reports filed before you turn this on stay as they are. Needs the GitHub repo above, GitHub features and a coordinator.</span></span></label>
      {#if f.worker_tools.player_reports.enabled}
        <label class="check"><span class="lbl">Title starts with</span><input type="text" class="narrow" bind:value={f.worker_tools.player_reports.title_prefix} placeholder="e.g. F8:" /></label>
        <label class="check"><span class="lbl">Label</span><input type="text" class="narrow" bind:value={f.worker_tools.player_reports.label} placeholder="e.g. player-report" /></label>
        <span class="small muted">How Council recognises a report. Fill in at least one; with both, a report needs both.</span>
        <label class="check"><span class="lbl">Workers at once</span><input type="number" min="1" max="10" class="num" bind:value={f.worker_tools.player_reports.at_once} /></label>
        <label class="check"><span class="lbl">Started per day, at most</span><input type="number" min="1" max="100" class="num" bind:value={f.worker_tools.player_reports.per_day} /></label>
        <label class="check top"><input type="checkbox" bind:checked={f.worker_tools.player_reports.merge_without_asking} /> <span>Let reviewed fixes merge without asking me <span class="small muted block">Off: once a fix passed review, a card asks you before Council clears it for merging.</span></span></label>
      {/if}
    </div>
    <label for="pc">Coordinator<span class="small muted block">Answers in the project chat and runs the workers.</span></label>
    <select id="pc" bind:value={f.coordinator_account_id} class="narrow2">
      <option value={null}>Pick later</option>
      {#each app.accounts as a (a.id)}<option value={a.id}>{a.name}</option>{/each}
    </select>
    <label for="pv">Second seat<span class="small muted block">Optional reviewer in the project chat; answers when @-mentioned or with “both reply”.</span></label>
    <div class="row">
      <select id="pv" bind:value={f.reviewer_account_id} class="narrow2">
        <option value={null}>None</option>
        {#each app.accounts as a (a.id)}<option value={a.id}>{a.name}</option>{/each}
      </select>
      <label class="check"><input type="checkbox" bind:checked={f.both_reply} /> both reply</label>
    </div>
    <label for="cr">Coordinator rules<span class="small muted block">Your own rules for this project's coordinator, added to Council's prompt. Workers don't see them (use Instructions for that).</span></label>
    <textarea id="cr" rows="6" bind:value={f.coordinator_rules} placeholder="e.g. Never run more than two graphical workers at once. Ask me before starting anything that touches the save format."></textarea>

    <label for="cp">Coordinator prompt<span class="small muted block">Empty = Council's default. Placeholders: {"{project}"}, {"{instructions}"}, {"{cap}"}, {"{repo_rules}"}.</span></label>
    <div>
      <textarea id="cp" rows="8" class="mono small" bind:value={f.coordinator_prompt} placeholder="(Council's default coordinator prompt)"></textarea>
      {#if f.coordinator_prompt}<button class="ghost small" onclick={() => (f.coordinator_prompt = "")}>Reset to default</button>{/if}
    </div>
  </div>

  {#if err}<div class="error-box small">{err}</div>{/if}
  <div class="row actions">
    <button class="primary" onclick={save} disabled={saving || !f.name.trim() || !f.short.trim()}>{start ? "Save" : "Create project"}</button>
    <button class="ghost" onclick={() => (app.view = start ? { kind: "project", id: start.id, section: "chat" } : { kind: "ask" })}>Cancel</button>
    <span class="grow"></span>
    {#if start}<button class="ghost danger" onclick={remove}>Delete project</button>{/if}
  </div>
</div>

<style>
  .grid { display: grid; grid-template-columns: 220px 1fr; gap: 12px 16px; align-items: start; margin-top: 16px; }
  .grid > label, .grid > span { padding-top: 6px; }
  .block { display: block; }
  .narrow { max-width: 200px; }
  .narrow2 { max-width: 280px; }
  .accts { display: flex; flex-direction: column; gap: 4px; padding-top: 4px; }
  .check { display: flex; gap: 8px; align-items: center; }
  .num { width: 70px; }
  .actions { margin-top: 20px; }
  .brow { display: block; text-align: left; }
  .ok-text { color: var(--ok); margin-top: 4px; }
  .bad-text { color: var(--bad); margin-top: 4px; }
  .error-box { margin-top: 12px; }
</style>
