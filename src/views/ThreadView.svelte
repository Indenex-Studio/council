<script lang="ts">
  import { follow } from "../lib/follow";
  import { isSend } from "../lib/enter";
  import ToolRun from "../lib/ToolRun.svelte";
  import { groupItems } from "../lib/toolrun";
  import CopyButton from "../lib/CopyButton.svelte";
  import { parkMessage } from "../lib/knowledge";
  import JumpNav from "../lib/JumpNav.svelte";
  import MicButton from "../lib/MicButton.svelte";
  import { joinText } from "../lib/voice.svelte";
  import { app } from "../lib/state.svelte";
  import { chat } from "../lib/chat.svelte";
  import { projects, statusInfo, profileLabel, elapsed } from "../lib/projects.svelte";
  import { api, isRemote, type FileChange, type Item } from "../lib/api.svelte";
  import BackendMark from "../lib/BackendMark.svelte";
  import Markdown from "../lib/Markdown.svelte";
  import DecisionCard from "../lib/DecisionCard.svelte";
  import VisualThumb from "../lib/VisualThumb.svelte";

  let { id }: { id: string } = $props();

  let tab = $state<"timeline" | "changes">("timeline");
  let text = $state("");
  let changes = $state<FileChange[] | null>(null);
  let changesErr = $state<string | null>(null);
  let openFiles = $state<Record<string, boolean>>({});
  let expanded = $state<Record<string, boolean>>({});
  let switching = $state(false);
  let shown = $state<{ instructions: string; task: string; cloud: boolean } | null>(null);
  async function toggleInstructions() {
    if (shown) {
      shown = null;
      return;
    }
    shown = (await projects.run(() => api.threadInstructions(id))) ?? null;
  }
  let switchTo = $state("");
  let switchModel = $state("");
  let scroller: HTMLElement | undefined = $state();
  let prOpen = $state(false);
  let prTitle = $state("");
  let prCloses = $state(false);
  let pr = $state<{ state: string; url: string } | null>(null);
  $effect(() => {
    pr = null;
    if (v?.thread.pr_url && app.settings?.github_enabled) api.threadPrState(id).then((x) => (pr = x)).catch(() => {});
  });
  const project = $derived(projects.list.find((p) => p.id === v?.thread.project_id));
  async function openPr() {
    const url = await projects.run(() => api.threadOpenPr(id, prTitle, prCloses));
    if (url) prOpen = false;
  }
  async function release() {
    const note = prompt("Where does the work stand? (posted with RELEASE)", "") ?? null;
    if (note === null) return;
    await projects.run(() => api.threadRelease(id, note));
  }

  $effect(() => {
    void id;
    tab = "timeline";
    changes = null;
    void projects.openThread(id);
  });
  const v = $derived(projects.view?.thread.id === id ? projects.view : null);
  let parked = $state<Record<string, boolean>>({});
  async function park(i: { id: string; text: string; thread_id: string }) {
    const pid = v?.thread.project_id;
    if (!pid) return;
    const ok = await projects.run(() => parkMessage(pid, i.text, { kind: "thread", id: i.thread_id, item: i.id }));
    if (ok !== undefined) parked[i.id] = true;
  }
  const t = $derived(v?.thread);
  const account = $derived(app.accounts.find((a) => a.id === t?.account_id));
  const busy = $derived(!!t && ["starting", "working", "waiting_for_you"].includes(t.status));

  // Follow the timeline while near the bottom.
  $effect(() => {
    void v?.items.length;
    void projects.live.length;
    queueMicrotask(() => follow(scroller));
  });

  async function loadChanges() {
    changesErr = null;
    try {
      changes = await api.threadChanges(id);
    } catch (e) {
      changesErr = String(e);
    }
  }
  $effect(() => {
    if (tab === "changes") void loadChanges();
  });
  // Refresh the diff when the worker edits or runs something.
  $effect(() => {
    if (tab !== "changes") return;
    const n = v?.items.filter((i) => i.kind === "tool" && i.status !== "running").length;
    void n;
    const h = setTimeout(loadChanges, 400);
    return () => clearTimeout(h);
  });

  async function send() {
    if (!text.trim()) return;
    const m = text;
    const ok = await projects.run(() => api.threadSend(id, m));
    if (ok !== undefined) text = "";
  }
  function onKey(e: KeyboardEvent) {
    if (isSend(e)) {
      e.preventDefault();
      void send();
    }
  }
  async function recoverSession() {
    const session = prompt("Enter the independently verified original cloud task session ID. Leave blank if unknown.")?.trim();
    if (session) await projects.run(() => api.recoverCloudSession(id, session));
  }
  async function recoverBase() {
    const oid = prompt("Enter the full original launch SHA from independent records for this worker. Leave blank if unknown.")?.trim().toLowerCase();
    if (oid) await projects.run(() => api.recoverCloudBase(id, oid));
  }
  async function abandonCapture() {
    const reason = prompt("Why is this capture irrecoverable? Council keeps the reason in its audit log.")?.trim();
    if (reason) await projects.run(() => api.abandonCloudCapture(id, reason));
  }
  async function remove() {
    if (!t) return;
    const hasWt = !!t.branch;
    const delWt = hasWt && confirm(`Also delete this worker's worktree folder? The branch ${t.branch} is kept either way.\n\nOK = delete the folder, Cancel = keep it.`);
    let force = false;
    if (delWt && v?.dirty) {
      force = confirm("The worktree has uncommitted changes. Delete them anyway? This can't be undone.");
      if (!force) return;
    }
    if (!confirm(`Remove the thread “${t.title}” from Council?`)) return;
    const ok = await projects.run(() => api.threadRemove(id, delWt, force));
    if (ok !== undefined) {
      await projects.loadWorkers();
      app.view = { kind: "project", id: t.project_id, section: "chat" };
    }
  }
  async function doSwitch() {
    if (!switchTo) return;
    const ok = await projects.run(() => api.threadSwitch(id, switchTo, switchModel.trim() || null));
    if (ok !== undefined) switching = false;
  }
  function toolIcon(label: string) {
    return { command: "$", read: "📄", edit: "✎", search: "⌕", mcp: "⚙" }[label] ?? "•";
  }
  function inputText(i: Item): string {
    const inp = i.data?.input;
    if (!inp) return "";
    if (typeof inp.command === "string") return inp.command;
    return JSON.stringify(inp, null, 2);
  }
  // A web page request (Claude's WebFetch): offer to add the site to Allowed websites.
  function webHost(i: Item): string | null {
    if (i.label !== "WebFetch") return null;
    try {
      return new URL(String(i.data?.input?.url ?? "")).hostname.replace(/^www\./, "") || null;
    } catch {
      return null;
    }
  }
  async function alwaysAllow(i: Item) {
    const host = webHost(i);
    if (!host) return;
    const s = await api.settingsGet();
    if (!s.allowed_sites.includes(host)) await api.settingsSet({ ...s, allowed_sites: [...s.allowed_sites, host] });
    await api.threadAnswer(id, i.id, true);
  }
</script>

{#if !v || !t}
  <div class="page"><p class="muted">Loading…</p></div>
{:else}
  <div class="thread">
    <header>
      <div class="row">
        <BackendMark kind={t.backend} size={20} />
        <h1 class="grow title">{t.title}</h1>
        {#if t.cloud}<span class="chip cloud" title="A Codex cloud task: runs on OpenAI's machines, not this computer">☁ Cloud</span>{/if}
        <span class="status row small"><span class="dot {statusInfo[t.status]?.dot}"></span>{statusInfo[t.status]?.label ?? t.status}</span>
        <span class="small muted">{elapsed(t.started_at, chat.now)}</span>
      </div>
      <div class="row small muted meta">
        <span>{account?.name ?? "removed account"}{t.model ? ` · ${t.model}` : ""}</span>
        <span>· {profileLabel[t.profile]}</span>
        {#if t.branch}<span>· <span class="mono">{t.branch}</span> from <span class="mono">{t.base}</span>{#if v.delivery}{#if v.delivery.uncommitted || v.delivery.unpushed > 0}<span class="warn-text"> · {[v.delivery.uncommitted ? "uncommitted changes" : "", v.delivery.unpushed > 0 ? `${v.delivery.unpushed} commit${v.delivery.unpushed === 1 ? "" : "s"} ${v.delivery.pushed ? "not pushed" : "not on GitHub yet"}` : ""].filter(Boolean).join(", ")}</span>{:else if v.delivery.commits > 0} · all on GitHub{/if}{/if}</span>{#if t.cloud && project?.github_repo}<span>· <button class="ghost link" onclick={() => api.openGithub(`https://github.com/${project!.github_repo}/tree/${t.branch}`)}>branch on GitHub ↗</button></span>{/if}{:else}<span>· scratch folder</span>{/if}
        {#if t.issue}<span>· {#if project?.github_repo}<button class="ghost link" onclick={() => api.openGithub(`https://github.com/${project!.github_repo}/issues/${t.issue}`)}>issue #{t.issue} ↗</button>{:else}issue #{t.issue}{/if}</span>{/if}
        {#if t.pr_url}<span>· <button class="ghost link" onclick={() => api.openGithub(t.pr_url!)}>PR{pr ? ` (${pr.state.toLowerCase()})` : ""} ↗</button></span>{/if}
      </div>
      <div class="row actions">
        {#if busy}
          <button onclick={() => projects.run(() => api.threadInterrupt(id))} title="End the current turn; the session stays open">Interrupt</button>
          <button onclick={() => projects.run(() => api.threadStop(id))} title="Stop the process">Stop</button>
        {:else if !v.running && t.status !== "done"}
          <button class="primary" onclick={() => projects.run(() => api.threadResume(id, null))}>Resume</button>
        {:else if t.cloud && t.status === "done" && t.session_id && !isRemote}
          {#if v.running}
            <button onclick={() => projects.run(() => api.threadStop(id))}>Stop capture</button>
          {:else}
            <button class="primary" title="Request only the private snapshot from the original session. Leave queued work untouched." onclick={() => projects.run(() => api.resumeCloudCapture(id))}>Resume capture</button>
          {/if}
        {/if}
        {#if t.cloud && !v.running && !isRemote}
          {#if t.session_id}
            <button class="ghost" onclick={recoverBase}>Recover launch base…</button>
          {:else}
            <button class="ghost" onclick={recoverSession}>Recover cloud session…</button>
          {/if}
          <button class="ghost danger" onclick={abandonCapture}>Abandon capture recovery…</button>
        {/if}
        <button class="ghost" onclick={() => { switching = !switching; switchTo = ""; }}>Switch account or model</button>
        <button class="ghost" class:on={!!shown} onclick={toggleInstructions} title="Everything this worker is told before its task">Instructions</button>
        {#if t.status !== "done"}<button class="ghost" onclick={() => projects.run(() => api.threadMarkDone(id))}>Mark done</button>{/if}
        {#if app.settings?.github_enabled && t.branch && project?.github_repo && !t.pr_url}<button class="ghost" onclick={() => { prOpen = !prOpen; prTitle = t.title; }}>{t.cloud ? "Open draft PR" : "Push and open PR"}</button>{/if}
        {#if app.settings?.github_enabled && t.issue && project?.github_repo}<button class="ghost" onclick={release} title="Remove the claimed labels and comment RELEASE">Release issue</button>{/if}
        <span class="grow"></span>
        <button class="ghost danger" onclick={remove}>Remove</button>
      </div>
      {#if prOpen}
        <div class="card switch row">
          <input type="text" class="grow" bind:value={prTitle} aria-label="PR title" />
          {#if t.issue}<label class="row small"><input type="checkbox" bind:checked={prCloses} /> Closes #{t.issue} (else “Part of”)</label>{/if}
          <button class="primary" onclick={openPr}>{t.cloud ? "Review draft on desktop…" : "Push and open PR"}</button>
          {#if t.cloud}
            <span class="small muted grow">Confirm the full commit and review in the desktop dialog before publishing {t.branch} into {t.base}. Recheck the draft head before marking ready.</span>
          {:else}
            <span class="small muted grow">Pushes {t.branch}, opens a PR into {t.base} with “Built by {t.backend === "codex" ? "Codex" : "Claude"}”, the lane label and the worker's last summary. Council never merges.</span>
          {/if}
        </div>
      {/if}
      {#if shown}
        <div class="card instr">
          <div class="small muted">{shown.cloud ? "Sent as the cloud task's first message, before the task." : "Given to the worker as its instructions (system prompt), as Council would send them now."} House rules: Settings → Workers.</div>
          <pre class="small">{shown.instructions}</pre>
          <div class="small muted">Task</div>
          <pre class="small">{shown.task}</pre>
        </div>
      {/if}
      {#if switching}
        <div class="card switch row">
          <span class="small">Stop and continue on</span>
          <select bind:value={switchTo} aria-label="Account">
            <option value="">choose…</option>
            {#each app.accounts.filter((a) => a.id !== t.account_id && app.accountHealth(a.id) !== "signed_out") as a (a.id)}<option value={a.id}>{a.name}</option>{/each}
          </select>
          <input type="text" placeholder="model (optional)" bind:value={switchModel} class="model" aria-label="Model" />
          <button class="primary" disabled={!switchTo} onclick={doSwitch}>Switch</button>
          <span class="small muted grow">Sessions can't move between accounts, so the new one starts with a summary of the work so far.</span>
        </div>
      {/if}
      {#if t.plan?.length}
        <ul class="plan small">
          {#each t.plan as p, i (i)}<li class={p.status}><span class="box">{p.status === "completed" ? "✓" : p.status === "in_progress" ? "◐" : "○"}</span>{p.text}</li>{/each}
        </ul>
      {/if}
      <div class="tabs row">
        <button class="ghost tab" class:on={tab === "timeline"} onclick={() => (tab = "timeline")}>Timeline</button>
        <button class="ghost tab" class:on={tab === "changes"} onclick={() => (tab = "changes")} disabled={!t.branch} title={t.branch ? "" : "No git repo for this project"}>Changes</button>
      </div>
    </header>

    {#if t.error && !busy}<div class="error-box small">{t.error}</div>{/if}
    {#if projects.error}<div class="error-box small">{projects.error}</div>{/if}

    {#if tab === "timeline"}
      <div class="scroll" bind:this={scroller}>
        {#each groupItems(v.items) as b, bi (b.id)}
          {#if b.tools}
            <ToolRun tools={b.tools} active={v.running && bi === groupItems(v.items).length - 1} />
          {:else}
          {@const i = b.item}
          {#if i.kind === "user"}
            <div class="user" data-item={i.id}>
              <div class="who small muted row">
                <span class="grow">{i.label}</span>
                {#if t.cloud && i.status}
                  <span class:warn-text={i.status === "uncertain"}>{i.status === "uncertain" ? "Delivery unknown · won’t resend automatically" : i.status === "sending" && !v.running ? "Delivery unknown" : i.status}</span>
                {/if}
                <span class="hov"><CopyButton text={i.text} /></span>
              </div>
              <Markdown text={i.text} />
            </div>
          {:else if i.kind === "assistant"}
            <div class="assistant" data-item={i.id}><Markdown text={i.text} /><div class="mact"><CopyButton text={i.text} /><button class="ghost tiny" onclick={() => park(i)} disabled={parked[i.id]} title="Put this on the parking lot">{parked[i.id] ? "Parked" : "Park"}</button></div></div>
          {:else if i.kind === "tool"}
            <div class="tool" class:err={i.status === "error"}>
              <button class="ghost line row" onclick={() => (expanded[i.id] = !expanded[i.id])} aria-expanded={!!expanded[i.id]}>
                <span class="ic">{toolIcon(i.label)}</span>
                <span class="grow mono cmd">{i.text}</span>
                <span class="small muted">{i.status === "running" ? "running…" : i.status === "error" ? "failed" : ""}</span>
              </button>
              {#if expanded[i.id]}
                <pre class="io"><b>Input</b>
{inputText(i)}{#if i.data?.output !== undefined}

<b>Output</b>
{i.data.output}{/if}</pre>
              {/if}
            </div>
          {:else if i.kind === "approval"}
            <div class="approval card" class:open={i.status === "open"}>
              <div class="small muted">{i.status === "open" ? `${account?.name ?? "The worker"} wants to do something outside its permissions` : i.status === "approved_for_thread" ? "Approved for this thread" : `Request ${i.status}`}</div>
              <div><b>{i.text}</b></div>
              {#if inputText(i)}<pre class="io">{inputText(i)}</pre>{/if}
              {#if i.status === "open"}
                <div class="row">
                  <button class="primary" onclick={() => projects.run(() => api.threadAnswer(id, i.id, true))}>Approve</button>
                  <button onclick={() => projects.run(() => api.threadAnswer(id, i.id, true, true))} title={t.backend === "codex" ? "Codex won't ask again for this kind of action in this session" : "Allow exactly this command for this thread from now on"}>Allow for this thread</button>
                  {#if webHost(i)}<button onclick={() => projects.run(() => alwaysAllow(i))} title="Add it to Settings → Allowed websites, so no worker asks for it again">Always allow {webHost(i)}</button>{/if}
                  <button onclick={() => projects.run(() => api.threadAnswer(id, i.id, false))}>Deny</button>
                </div>
              {/if}
            </div>
          {:else if i.kind === "denied"}
            <div class="approval card">
              <div class="small muted">Blocked by the “{profileLabel[t.profile]}” profile</div>
              <pre class="io">{i.text}</pre>
              {#if i.status === "denied"}<button class="small" onclick={() => projects.run(() => api.threadRerunDenied(id, i.id))}>Re-run with approval</button>{:else}<span class="small muted">Approved and re-run.</span>{/if}
            </div>
          {:else if i.kind === "image"}
            <div class="card imgitem">
              <div class="small muted">{i.label} shared {i.data?.kind === "concept" ? "concept art" : i.data?.kind === "final" ? "the final result" : "a progress update"}</div>
              <VisualThumb id={String(i.data?.visual)} mime={i.data?.mime ?? null} caption={i.text} size={320} />
              {#if i.text}<div class="small">{i.text}</div>{/if}
            </div>
          {:else if i.kind === "signoff"}
            <div class="approval card review" class:passed={i.status === "approved"} class:failed={i.status === "changes"}>
              <div class="small muted">Visual sign-off · {i.status === "approved" ? "approved" : "changes requested"}</div>
              <div>{i.text}</div>
            </div>
          {:else if i.kind === "review"}
            <div class="approval card review" class:passed={i.status === "passed"} class:failed={i.status === "failed"}>
              <div class="small muted">Review by {i.label} · {i.status === "passed" ? "passed" : "failed"} at <span class="mono">{String(i.data?.commit ?? "").slice(0, 8)}</span></div>
              <Markdown text={i.text} />
            </div>
          {:else if i.kind === "note"}
            <div class="system small muted">{i.text.replace(/^\[Council\]\s*/, "")}</div>
          {:else if i.kind === "error"}
            <div class="error-box small">{i.text}</div>
          {:else}
            <div class="system small muted">{i.text}</div>
          {/if}
          {/if}
        {/each}
        {#if projects.live}
          <div class="assistant live"><Markdown text={projects.live} /></div>
        {:else if t.status === "working"}
          <div class="small muted working"><span class="dot work"></span> {t.last_activity ?? "Working…"}</div>
        {/if}
        <JumpNav {scroller} key={id} mine=".user" />
    </div>
    {:else}
      <div class="scroll">
        {#if changesErr}<div class="error-box small">{changesErr}</div>{/if}
        {#if changes && changes.length === 0}<p class="muted small">No changes yet on {t.branch}.</p>{/if}
        {#each changes ?? [] as c (c.path)}
          <div class="file">
            <button class="ghost line row" onclick={() => (openFiles[c.path] = !openFiles[c.path])}>
              <span class="mono grow">{c.path}</span>
              <span class="small muted">{c.status}</span>
              <span class="small add">+{c.added}</span><span class="small del">−{c.removed}</span>
            </button>
            {#if openFiles[c.path]}
              <pre class="diff">{#each c.patch.split("\n") as l, k (k)}<span class:a={l.startsWith("+") && !l.startsWith("+++")} class:d={l.startsWith("-") && !l.startsWith("---")} class:h={l.startsWith("@@")}>{l}
</span>{/each}</pre>
            {/if}
          </div>
        {/each}
      </div>
    {/if}

    {#each projects.openDecisions.filter((d) => d.thread_id === id) as d (d.id)}<DecisionCard {d} />{/each}
    <div class="composer card">
      <textarea rows="2" bind:value={text} onkeydown={onKey} placeholder={busy ? "Message the worker (it reads this mid-task)…" : v.running ? "Message the worker…" : "Send a message to resume the worker…"} aria-label="Message"></textarea>
      <div class="row"><span class="grow small muted">Enter to send · Shift+Enter for a new line · messages are labelled with your name</span><MicButton onText={(x) => (text = joinText(text, x))} /><button class="primary" onclick={send} disabled={!text.trim() || t.status === "done"}>Send</button></div>
    </div>
  </div>
{/if}

<style>
  .warn-text { color: var(--warn, #c98a1b); }
  .instr { margin-top: 8px; padding: 10px 12px; max-height: 50vh; overflow: auto; }
  .instr pre { white-space: pre-wrap; margin: 6px 0 10px; }
  .thread { height: 100%; display: flex; flex-direction: column; padding: 16px 24px; gap: 8px; }
  header { display: flex; flex-direction: column; gap: 4px; padding-right: 36px; }
  .title { font-size: 18px; margin: 0; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .status { gap: 6px; }
  .meta { flex-wrap: wrap; gap: 4px; }
  .actions { gap: 4px; flex-wrap: wrap; }
  .switch { flex-wrap: wrap; padding: 8px 10px; }
  .switch select, .model { width: auto; }
  .link { padding: 0 2px; color: var(--accent); }
  .plan { list-style: none; margin: 4px 0; padding: 6px 10px; background: var(--hover); border-radius: 6px; }
  .plan li { display: flex; gap: 6px; }
  .plan li.completed { color: var(--muted); text-decoration: line-through; }
  .box { width: 14px; }
  .tabs { border-bottom: 1px solid var(--border); gap: 0; }
  .tab { border-radius: 6px 6px 0 0; border-bottom: 2px solid transparent; }
  .tab.on { border-bottom-color: var(--accent); font-weight: 600; }
  .scroll { flex: 1; overflow: auto; display: flex; flex-direction: column; gap: 6px; padding: 4px 0; }
  .user { align-self: flex-end; max-width: 80%; background: var(--selected); border-radius: 12px; padding: 6px 14px 8px; }
  .who { margin-bottom: 2px; }
  .assistant { max-width: 900px; background: var(--surface); border: 1px solid var(--border); border-radius: 12px; padding: 10px 16px 12px; }
  .live { opacity: 0.85; }
  .tool { border: 1px solid var(--border); border-radius: 6px; background: var(--surface); }
  .tool.err { border-color: color-mix(in srgb, var(--bad) 45%, var(--border)); }
  .line { width: 100%; border: none; text-align: left; padding: 3px 8px; gap: 8px; }
  .ic { width: 16px; text-align: center; color: var(--muted); }
  .cmd { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .io { margin: 0; padding: 8px 10px; background: var(--code-bg); font-family: var(--mono); font-size: 12px; white-space: pre-wrap; max-height: 360px; overflow: auto; border-radius: 0 0 6px 6px; }
  .approval { display: flex; flex-direction: column; gap: 6px; padding: 10px 12px; }
  .approval.open { border-color: var(--warn); box-shadow: 0 0 0 1px var(--warn); }
  .chip.cloud { border: 1px solid var(--accent); color: var(--accent); border-radius: 999px; padding: 0 8px; font-size: 12px; }
  .imgitem { display: flex; flex-direction: column; gap: 6px; padding: 10px 12px; align-items: flex-start; }
  .review.passed { border-left: 3px solid var(--ok, #2a9d55); }
  .review.failed { border-left: 3px solid var(--danger, #c33); }
  .system { text-align: center; }
  .working { display: flex; align-items: center; gap: 6px; padding: 4px; }
  .file { border: 1px solid var(--border); border-radius: 6px; }
  .add { color: var(--ok); }
  .del { color: var(--bad); }
  .diff { margin: 0; font-family: var(--mono); font-size: 12px; background: var(--code-bg); padding: 6px 8px; overflow: auto; max-height: 500px; }
  .diff .a { background: color-mix(in srgb, var(--ok) 18%, transparent); display: block; }
  .diff .d { background: color-mix(in srgb, var(--bad) 18%, transparent); display: block; }
  .diff .h { color: var(--muted); display: block; }
  .composer { display: flex; flex-direction: column; gap: 6px; padding: 10px; }
  textarea { resize: vertical; }
  .mact { display: flex; justify-content: flex-end; opacity: 0; }
  .assistant:hover .mact, .mact:focus-within { opacity: 1; }
  .mact button { font-size: 11.5px; padding: 0 6px; }
  @media (hover: none) { .mact { opacity: 0.7; } }
  .hov { opacity: 0; }
  .user:hover .hov, .hov:focus-within { opacity: 1; }
  @media (hover: none) { .hov { opacity: 0.7; } }
</style>
