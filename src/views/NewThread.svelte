<script lang="ts">
  import { autoClear } from "../lib/flash.svelte";
  import MicButton from "../lib/MicButton.svelte";
  import { joinText } from "../lib/voice.svelte";
  import { app } from "../lib/state.svelte";
  import { projects, profileLabel } from "../lib/projects.svelte";
  import { api as council, type Profile, type Project } from "../lib/api.svelte";
  import { workerApi } from "../lib/orchestration";
  import BackendMark from "../lib/BackendMark.svelte";
  import WorkerModel from "../lib/WorkerModel.svelte";

  let { project, issue = null }: { project: Project; issue?: number | null } = $props();

  // svelte-ignore state_referenced_locally
  const firstDefault = project.default_worker_accounts.find((id) => app.accountHealth(id) !== "signed_out");
  let title = $state("");
  let task = $state("");
  let accountId = $state<string>(firstDefault ?? app.accounts.find((a) => app.accountHealth(a.id) === "ok")?.id ?? app.accounts[0]?.id ?? "");
  let profile = $state<Profile>("edit_in_worktree");
  let model = $state("");
  let visual = $state(false);
  let smallTweak = $state(false);

  // Which computer: starts at the default from Settings → Devices.
  let device = $state(app.settings?.default_device ?? "");
  // Graphical work has its own default computer.
  $effect(() => {
    device = (visual ? app.settings?.visual_device : app.settings?.default_device) ?? "";
  });
  const isCodex = $derived(app.accounts.find((a) => a.id === accountId)?.kind === "codex");
  let cloud = $derived(!visual && (isCodex ? project.worker_tools.cloud_default : !!project.worker_tools.claude_cloud_default));
  const cloudError = $derived(profile === "read_only" ? "Read-only cloud execution is unsupported. Choose On this computer for local review." :
    !project.github_repo ? "Cloud requires a GitHub repository." : visual ? "Choose local for graphical work." :
    !isCodex && (!app.settings?.github_enabled || profile !== "edit_in_worktree" || model.trim()) ? "Claude cloud requires GitHub features, Edit in worktree and an empty model override." : "");
  // svelte-ignore state_referenced_locally
  let issueNo = $state<string>(issue ? String(issue) : "");
  $effect(() => {
    if (issue && !title) council.githubIssue(project.id, issue).then((i) => { title ||= i.title; task ||= `GitHub issue #${i.number}: ${i.title}\n${i.url}\n\n${i.body ?? ""}`; }).catch(() => {});
  });
  let err = $state<string | null>(null);
  autoClear(() => err, () => (err = null));
  let starting = $state(false);
  let effort = $state("");
  let blocked = $state(false);

  const profiles: { id: Profile; help: string }[] = [
    { id: "read_only", help: "Read files and run read-only commands." },
    { id: "edit_in_worktree", help: "Edit files in its worktree and run your allowed commands (build, test, git commit). Its PR opens through Council after a reviewer passes it." },
    { id: "edit_and_push", help: "As above, but it can push and open a PR itself, without review. If your repo auto-merges, unreviewed work can merge. Never merges itself." },
  ];

  async function start() {
    if (blocked || (cloud && cloudError)) {
      err = "Resolve the model selection before starting a worker.";
      return;
    }
    const api = workerApi(council, effort);
    err = null;
    starting = true;
    try {
      const t = await api.threadCreate({ project_id: project.id, title, task, account_id: accountId, profile, model: model.trim() || null, issue: issueNo.trim() ? Number(issueNo) : null, visual, small_tweak: visual && smallTweak, cloud, device: cloud ? null : device });
      await projects.loadWorkers();
      app.view = { kind: "thread", id: t.id, projectId: project.id };
    } catch (e) {
      err = String(e);
    } finally {
      starting = false;
    }
  }
</script>

<div class="page">
  <h1>New thread</h1>
  <p class="muted small">
    A thread is one worker on one task: its own {project.repo_path ? "git worktree and branch" : "scratch folder (this project has no repo)"}, its own session, on the account you pick.
  </p>
  <div class="grid">
    <label for="tt">Title</label>
    <input id="tt" type="text" bind:value={title} placeholder="Fix the login bug" />
    <label for="tk">Task<span class="small muted block">A self-contained brief. It's the worker's first message.</span></label>
    <div class="taskbox">
      <textarea id="tk" rows="8" bind:value={task} placeholder="What to do, where, how to check it's done…"></textarea>
      <div class="row"><span class="grow"></span><MicButton onText={(t) => (task = joinText(task, t))} /></div>
    </div>
    <span>Worker</span>
    <div class="accts">
      {#each app.accounts as a (a.id)}
        {@const h = app.accountHealth(a.id)}
        <label class="check" class:dim={h === "signed_out"}>
          <input type="radio" name="acct" value={a.id} bind:group={accountId} disabled={h === "signed_out"} />
          <BackendMark kind={a.kind} size={14} /> {a.name} <span class="small muted">{a.kind === "claude" ? "Claude Code" : "Codex"}{h === "limited" ? " · at usage limit" : h === "signed_out" ? " · signed out" : ""}</span>
        </label>
      {/each}
    </div>
    <span>Permissions</span>
    <div class="accts">
      {#each profiles as p (p.id)}
        <label class="check top"><input type="radio" name="prof" value={p.id} bind:group={profile} /><span><b>{profileLabel[p.id]}</b> <span class="small muted">{p.help}</span></span></label>
      {/each}
    </div>
    <span>Runs</span>
    <div class="accts">
      <label class="check"><input type="radio" name="where" value={true} bind:group={cloud} /> <span><b>In the cloud</b> <span class="small muted">{isCodex ? "Codex cloud task" : "Claude Code on the web · sends your brief, project instructions and house rules. Council follows its pushes and check-ins, and replaces a session that goes silent."}</span></span></label>
      <label class="check"><input type="radio" name="where" value={false} bind:group={cloud} /> <span><b>On this computer</b> <span class="small muted">its own worktree; can use your apps and Council's image tools</span></span></label>
      {#if cloud && cloudError}<span class="small warn-text">{cloudError}</span>{/if}
      {#if !cloud && (app.settings?.devices ?? []).length}
        <label class="row small dev"><span class="muted">Computer</span>
          <select bind:value={device} aria-label="Which computer runs it">
            <option value="">this computer</option>
            {#each app.settings?.devices ?? [] as d (d.name)}<option value={d.name} disabled={!d.repos[project.id]}>{d.name}{d.repos[project.id] ? "" : " (no repo set)"}</option>{/each}
          </select>
        </label>
      {/if}
    </div>
    <span>Graphical work</span>
    <div class="accts">
      <label class="check top"><input type="checkbox" bind:checked={visual} /> <span>You pick from a few looks before it builds one, and sign off the result before its PR <span class="small muted block">For anything you judge by looking at it: models, lighting, weather, animation, UI style, levels.</span></span></label>
      {#if visual}<label class="check top"><input type="checkbox" bind:checked={smallTweak} /> <span>Small tweak: skip the looks <span class="small muted block">When you already say exactly what should change.</span></span></label>{/if}
    </div>
    <label for="ti">GitHub issue<span class="small muted block">Optional. Goes into the branch name; with GitHub features on, Council claims it.</span></label>
    <input id="ti" type="text" class="narrow" inputmode="numeric" bind:value={issueNo} placeholder="e.g. 5671" />
    <label for="tm">Model<span class="small muted block">Optional. An explicit choice overrides routing defaults.</span></label>
    <WorkerModel {visual} projectId={project.id} {accountId} {cloud} bind:model bind:effort bind:blocked />
  </div>
  {#if err}<div class="error-box small">{err}</div>{/if}
  <div class="row actions">
    <button class="primary" onclick={start} disabled={blocked || starting || (cloud && !!cloudError) || !title.trim() || !task.trim() || !accountId}>{starting ? "Starting…" : "Start worker"}</button>
    <button class="ghost" onclick={() => (app.view = { kind: "project", id: project.id, section: "chat" })}>Cancel</button>
  </div>
</div>

<style>
  .grid { display: grid; grid-template-columns: 200px 1fr; gap: 12px 16px; align-items: start; margin-top: 16px; }
  .grid > label, .grid > span { padding-top: 6px; }
  .block { display: block; }
  .narrow { max-width: 220px; }
  .accts { display: flex; flex-direction: column; gap: 6px; padding-top: 4px; }
  .check { display: flex; gap: 8px; align-items: center; }
  .check.top { align-items: flex-start; }
  .dim { opacity: 0.5; }
  .actions { margin-top: 20px; }
  .error-box { margin-top: 12px; }
  .dev { gap: 8px; margin-top: 4px; }
  .dev select { width: auto; }
</style>
