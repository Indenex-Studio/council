<script lang="ts">
  import { ask } from "../lib/ask";
  import Attachments from "../lib/Attachments.svelte";
  import AttachButton from "../lib/AttachButton.svelte";
  import DeliveryStatus from "../lib/DeliveryStatus.svelte";
  import MessageImages from "../lib/MessageImages.svelte";
  import { imageInput } from "../lib/images.svelte";
  import { Timeline, draftFor } from "../lib/timeline.svelte";
  import { onMount, untrack } from "svelte";
  import { isSend } from "../lib/enter";
  import ToolRun from "../lib/ToolRun.svelte";
  import { groupItems } from "../lib/toolrun";
  import CopyButton from "../lib/CopyButton.svelte";
  import { parkMessage } from "../lib/knowledge";
  import JumpNav from "../lib/JumpNav.svelte";
  import OlderMessages from "../lib/OlderMessages.svelte";
  import { historyOf, threadPlace } from "../lib/ui131/continuity";
  import { visitHere } from "../lib/ui131/continuity/visit";
  import MicButton from "../lib/MicButton.svelte";
  import { dictationTarget, joinText } from "../lib/voice.svelte";
  import { app } from "../lib/state.svelte";
  import { chat } from "../lib/chat.svelte";
  import { webSessionOf, whyStopped } from "../lib/webSession";
  import { projects, workerStatus, cloudProgressAge, cloudTime, profileLabel, elapsed } from "../lib/projects.svelte";
  import { api, type FileChange, type Item, type WebSession } from "../lib/api.svelte";
  import { openGithub } from "../lib/openOutside";
  import BackendMark from "../lib/BackendMark.svelte";
  import Markdown from "../lib/Markdown.svelte";
  import ThreadText from "../lib/ThreadText.svelte";
  import DecisionCard from "../lib/DecisionCard.svelte";
  import SharedMedia from "../lib/SharedMedia.svelte";
  import RoutingDialog from "../lib/RoutingDialog.svelte";
  import WorkerModel from "../lib/WorkerModel.svelte";
  import { canAcknowledgeHistory, isCodexHistory, lastCodexTurn } from "../lib/codexHistory";

  let { id }: { id: string } = $props();

  let tab = $state<"timeline" | "changes">("timeline");
  // The parent keys this component by conversation, including all asynchronous actions.
  const owner = untrack(() => projects.workers.find(w => w.thread.id === id)?.thread);
  const projectId = untrack(() => app.view.kind === "thread" ? app.view.projectId : owner?.project_id);
  const timeline = new Timeline<import("../lib/api.svelte").ThreadView>(untrack(() => id), true, () => scroller,
    JSON.stringify([owner?.project_id, owner?.account_id, owner?.session_id]),
    projectId);
  const visit = visitHere(threadPlace(timeline.id, projectId ?? ""));
  const draft = draftFor("ThreadView:" + timeline.id, projectId);
  const onDictation = draft.capture(joinText);
  onMount(() => timeline.start());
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
  let switchBlocked = $state(false);
  const items = $derived(timeline.view?.items ?? []);
  const deliveryLabels: Record<string, string> = {
    cloud_pending: "Pending · not sent",
    cloud_queued: "Queued",
    cloud_sending: "Sending · delivery unconfirmed",
    cloud_retry: "Busy · rejected, retry scheduled",
    cloud_rejected: "Rejected as busy · not sent",
    cloud_uncertain: "Delivery uncertain · check the Codex task before continuing",
    cloud_acknowledged: "Delivery uncertainty acknowledged · no resend",
    cloud_sent: "Delivered",
    cloud_failed: "Turn failed",
  };
  const outbox = $derived(items.filter(i => i.kind === "user" &&
    ["cloud_pending", "cloud_queued", "cloud_sending", "cloud_retry", "cloud_rejected", "cloud_uncertain"].includes(i.status ?? "")));
  const recovery: Record<string, string> = {
    cloud_uncertain: "Acknowledge without resending",
    cloud_rejected: "Retry rejected message",
    cloud_pending: "Send pending message",
  };
  const blocks = $derived(groupItems(items));
  let scroller: HTMLElement | undefined = $state();
  let prOpen = $state(false);
  let prTitle = $state("");
  let prCloses = $state(false);
  let pr = $state<{ state: string; url: string } | null>(null);
  const prUrl = $derived(timeline.view?.thread.pr_url);
  const webNote: Partial<Record<WebSession["state"], string>> = {
    starting: "Council sees only what the session checks in and pushes. It is asked to check in first.",
    asked: "It stopped and waits for an answer to its question.",
    messaged: "It was sent a message and hasn't shown a sign since.",
    quiet: "No check-in or push for a while. It may still be working: open it on Claude to see.",
    finished: "It says that it finished everything it was asked.",
    unread: "Council hasn't looked for check-ins and pushes lately, so it can't tell whether this session is working. Open it on Claude to see.",
  };
  const historyOnly = $derived(isCodexHistory(timeline.view?.thread));
  $effect(() => {
    let active = true;
    pr = null;
    if (!historyOnly && prUrl && app.settings?.github_enabled) {
      void api.threadPrState(id).then(x => { if (active) pr = x; }).catch(() => {});
    }
    return () => { active = false; };
  });
  const project = $derived(projects.list.find((p) => p.id === v?.thread.project_id));
  async function openPr() {
    const url = await timeline.mutate(() => api.threadOpenPr(id, prTitle, prCloses));
    if (url) prOpen = false;
  }
  async function release() {
    if (!timeline.canAct) return;
    const note = prompt("Where does the work stand? (posted with RELEASE)", "") ?? null;
    if (note === null) return;
    await timeline.mutate(() => api.threadRelease(id, note));
  }

  const v = $derived(timeline.view);
  let parked = $state<Record<string, boolean>>({});
  async function park(i: { id: string; text: string; thread_id: string }) {
    const pid = v?.thread.project_id;
    if (!pid) return;
    const ok = await timeline.mutate(() => parkMessage(pid, i.text, { kind: "thread", id: i.thread_id, item: i.id }));
    if (ok !== undefined) parked[i.id] = true;
  }
  // The worker list is read again whenever Council looked for signs of a web session.
  const listed = $derived(projects.workers.find(w => w.thread.id === id)?.thread);
  const t = $derived(v && listed?.web_session && listed.status === v.thread.status ? { ...v.thread, web_session: listed.web_session } : v?.thread);
  const web = $derived(t ? webSessionOf(t) : null);
  const cloud = $derived(t?.cloud && t.backend === "codex" ? t.cloud_monitor : null);
  const lastProgress = $derived(cloudTime(cloud?.last_activity, chat.now));
  const lastEvent = $derived(cloudTime(cloud?.last_event, chat.now));
  const account = $derived(app.accounts.find((a) => a.id === t?.account_id));
  const claudeWeb = $derived(t?.cloud && t.backend === "claude");
  const busy = $derived(!!t && ["starting", "working", "waiting_for_you"].includes(t.status));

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
    const n = items.filter((i) => i.kind === "tool" && i.status !== "running").length;
    void n;
    const h = setTimeout(loadChanges, 400);
    return () => clearTimeout(h);
  });

  async function send() {
    if (!t || !canSend) return;
    const m = draft.text;
    const images = draft.snapshot(m, t.account_id);
    const revision = draft.revision;
    draft.posting = true;
    try {
      const account = t.account_id;
      const sent = await timeline.mutate(async () => {
        await api.threadSend(id, m, images.ids, account ?? undefined, images.sendId);
        images.accept();
        return true;
      });
      if (sent && draft.revision === revision) {
        draft.text = "";
        scroller?.dispatchEvent(new Event("sent"));
      }
    } finally {
      draft.posting = false;
    }
  }
  function onKey(e: KeyboardEvent) {
    if (isSend(e)) {
      e.preventDefault();
      void send();
    }
  }
  async function remove() {
    if (!timeline.canAct || !timeline.gitReady || !t) return;
    const hasWt = !!t.branch && !t.cloud;
    const { title, project_id: projectId } = t;
    const delWt = hasWt && await ask("Also delete this worker's worktree folder?", {
      ok: "Delete the folder", cancel: "Keep the folder", danger: true,
      detail: `The branch ${t.branch} is kept either way. Council asks once more before it removes the thread.`,
    });
    let force = false;
    if (delWt && v?.dirty) {
      force = await ask("The worktree has uncommitted changes. Delete them anyway?", { ok: "Delete the changes", detail: "This can't be undone.", danger: true });
      if (!force) return;
    }
    const folder = !hasWt ? undefined : force ? "Its worktree folder and the uncommitted changes in it are deleted."
      : delWt ? "Its worktree folder is deleted." : "Its worktree folder is kept.";
    if (!await ask(`Remove the thread “${title}” from Council?`, { ok: "Remove", detail: folder, danger: true })) return;
    const ok = await timeline.mutate(() => api.threadRemove(id, delWt, force));
    if (ok !== undefined) {
      await projects.loadWorkers();
      if (app.view.kind !== "thread" || app.view.id !== id) return;
      app.view = { kind: "project", id: projectId, section: "chat" };
    }
  }
  async function doSwitch() {
    if (!switchTo || switchBlocked) return;
    const ok = await timeline.mutate(() => api.threadSwitch(id, switchTo, switchModel.trim() || null));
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
    if (!host || !t || t.generation === undefined || !timeline.canApprove(i)) return;
    await api.threadAllowSite(id, i.id, t.generation, host);
  }
  const canAttach = $derived(timeline.canAct && !!t && !t.cloud && t.status !== "done");
  const canSend = $derived(!!t && !historyOnly && timeline.canAct && (t.status !== "done" || !!t.cloud && !!t.session_id && t.profile !== "read_only") &&
    (!claudeWeb || !!t.session_id) && !draft.posting && !draft.blocked &&
    (draft.pending.length ? canAttach : !!draft.text.trim()));
  const scope = $derived(JSON.stringify([projectId, t?.account_id]));
</script>

{#if !v || !t}
  <div class="page"><p class="muted">{timeline.error || "Loading…"}</p>
    {#if timeline.error && timeline.active}<button disabled={timeline.loading} onclick={() => timeline.refresh()}>Retry</button>{/if}</div>
{:else}
  {@const status = workerStatus(t, chat.now)}
  <div class="thread">
    <header>
      <div class="row">
        <BackendMark kind={t.backend} size={20} />
        <span class="muted" title="Thread number">T{t.number}</span>
        <h1 class="grow title">{t.title}</h1>
        {#if t.cloud}<span class="chip cloud">☁ {claudeWeb ? "Claude web" : "Codex cloud"}</span>{/if}
        <span class="status row small"><span class="dot {status?.dot}"></span>{status?.label ?? t.status}</span>
        {#if !historyOnly && !cloud?.passive}<span class="small muted">{elapsed(t.started_at, chat.now)}</span>{/if}
      </div>
      <div class="row small muted meta">
        <span>{account?.name ?? "removed account"}{t.model ? ` · ${t.model}` : ""}</span>
        {#if !t.cloud}<RoutingDialog projectId={t.project_id} targets={[t]} disabled={!timeline.canAct} />{/if}
        <span>· {profileLabel[t.profile]}</span>
        {#if t.branch}<span>· <span class="mono">{t.branch}</span> from <span class="mono">{t.base}</span>{#if v.delivery}{#if v.delivery.uncommitted || v.delivery.unpushed > 0}<span class="warn-text"> · {[v.delivery.uncommitted ? "uncommitted changes" : "", v.delivery.unpushed > 0 ? `${v.delivery.unpushed} commit${v.delivery.unpushed === 1 ? "" : "s"} ${v.delivery.pushed ? "not pushed" : "not on GitHub yet"}` : ""].filter(Boolean).join(", ")}</span>{:else if v.delivery.commits > 0} · all on GitHub{/if}{/if}</span>{#if t.cloud && project?.github_repo}<span>· <button class="ghost link" onclick={() => openGithub(`https://github.com/${project!.github_repo}/tree/${t.branch}`)}>branch on GitHub ↗</button></span>{/if}{:else}<span>· scratch folder</span>{/if}
        {#if t.issue}<span>· {#if project?.github_repo}<button class="ghost link" onclick={() => openGithub(`https://github.com/${project!.github_repo}/issues/${t.issue}`)}>issue #{t.issue} ↗</button>{:else}issue #{t.issue}{/if}</span>{/if}
        {#if t.pr_url}<span>· <button class="ghost link" onclick={() => openGithub(t.pr_url!)}>PR{pr ? ` (${pr.state.toLowerCase()})` : ""} ↗</button></span>{/if}
      </div>
      {#if historyOnly}
        <div class="small history">
          <div>{#if t.session_id}Codex task <span class="mono">{t.session_id}</span>{:else}Task ID unavailable{/if}</div>
          <div>{lastCodexTurn(t)}{#if lastEvent && (cloud?.state === "completed" || cloud?.state === "failed")} · {lastEvent}{/if}</div>
          <div class="muted">{cloudProgressAge(t, chat.now)}{#if lastProgress} · {lastProgress}{/if}</div>
          <div class="muted">Current status unknown. This read-only history stays local. Sending and retries are disabled.</div>
        </div>
      {:else if t.cloud && t.backend === "codex" && !cloud}
        <div class="small muted">{cloudProgressAge(t, chat.now)}</div>
      {:else if cloud}
        {@const lastBusy = cloudTime(cloud.last_busy, chat.now)}
        {@const streamLoss = cloudTime(cloud.transport_error, chat.now)}
        <div class="small muted">
          {#if t.session_id}Task <span class="mono">{t.session_id}</span> · {/if}
          {#if outbox.length}
            <div class="warn-text">{outbox.length} unresolved {outbox.length === 1 ? "message" : "messages"} · {deliveryLabels[outbox[0].status!]}
              {#if recovery[outbox[0].status!]}
                {v.running ? "Resolve the oldest message below first." : "Restore the monitor to resolve the queue."}
              {/if}
            </div>
          {/if}
          {cloudProgressAge(t, chat.now)}{#if lastProgress} · {lastProgress}{/if}
          {#if lastProgress && cloud.activity} ({cloud.activity}){/if}
          · Last Codex event {lastEvent ?? "unknown"}
          {#if lastBusy} · Busy confirmed {lastBusy}{/if}
          {#if streamLoss} · Last stream loss {streamLoss}{/if}
          · Local CLI help checked {cloudTime(cloud.last_check, chat.now) ?? "unknown"}
          {#if cloud.disconnected || cloud.state === "stale" || (t.status === "stopped" && cloud.state !== "completed")}
            <div class="warn-text">
              Status unknown. No passive reconnect or replay. Check this task at chatgpt.com/codex.
              {#if t.session_id && t.status !== "done"}
                <button class="ghost link" disabled={!!draft.text || draft.posting} onclick={() => draft.text = "Please summarize the previous turn, including checks, pushed branch and last commit. Do not make further changes."}>Draft summary request</button>
                Sending starts a new turn.
              {/if}
            </div>
          {/if}
        </div>
      {/if}
      {#if web}
        <div class="small muted">
          {#if web.check_in_at}Last check-in <span title={cloudTime(web.check_in_at, chat.now)}>{elapsed(web.check_in_at, chat.now)} ago</span>{#if web.check_in}: “{web.check_in}”{/if}{:else}No check-in yet{/if}
          · {#if web.pushed_at}Last push seen <span title={cloudTime(web.pushed_at, chat.now)}>{elapsed(web.pushed_at, chat.now)} ago</span>{:else}No push yet{/if}
          {#if web.state === "stopped"}<div class="warn-text">{whyStopped(web)}. It goes on only when it gets a message.</div>{/if}
          {#if webNote[web.state]}<div class:warn-text={web.state === "quiet" || web.state === "asked"}>{webNote[web.state]}</div>{/if}
        </div>
      {/if}
      {#if !historyOnly}
      <div class="row actions">
        {#if claudeWeb}
          {#if t.session_id}
            <button disabled={!timeline.canAct} onclick={() => timeline.mutate(() => api.openClaudeCloud(t.session_id!))}>Open on Claude to read or stop it ↗</button>
            <button disabled={!timeline.canAct || busy} onclick={() => timeline.mutate(() => api.threadResume(id, null))}>Check GitHub delivery</button>
          {:else}
            <span class="small muted">No confirmed session. Mark this done and start a new worker.</span>
          {/if}
        {:else if busy}
          {#if !cloud?.passive}
            <button disabled={!timeline.canAct} onclick={() => timeline.mutate(() => api.threadInterrupt(id))} title="End the current turn; the session stays open">Interrupt</button>
          {/if}
          <button disabled={!timeline.canAct} onclick={() => timeline.mutate(() => api.threadStop(id))} title={cloud?.passive ? "Stop local monitoring only" : "Stop the process"}>{cloud?.passive ? "Stop monitor" : "Stop"}</button>
        {:else if timeline.runningKnown && !v.running && t.status !== "done"}
          <button class="primary" disabled={!timeline.canAct} onclick={() => timeline.mutate(() => api.threadResume(id, null))}>{t.cloud && t.backend === "codex" ? "Restore monitor" : "Resume"}</button>
        {/if}
        {#if !t.cloud}<button class="ghost" disabled={!timeline.canAct} onclick={() => { switching = !switching; switchTo = ""; }}>Switch account or model</button>{/if}
        <button class="ghost" class:on={!!shown} onclick={toggleInstructions} title="Everything this worker is told before its task">Instructions</button>
        {#if t.status !== "done"}<button class="ghost" disabled={!timeline.canAct || (claudeWeb && busy)} onclick={() => timeline.mutate(() => api.threadMarkDone(id))}>Mark done</button>{/if}
        {#if app.settings?.github_enabled && t.branch && project?.github_repo && !t.pr_url}<button class="ghost" disabled={!timeline.canAct} onclick={() => { prOpen = !prOpen; prTitle = t.title; }}>{t.cloud ? "Open reviewed draft" : "Push and open draft"}</button>{/if}
        {#if app.settings?.github_enabled && t.issue && project?.github_repo}<button class="ghost" disabled={!timeline.canAct} onclick={release} title="Remove the claimed labels and comment RELEASE">Release issue</button>{/if}
        <span class="grow"></span>
        <button class="ghost danger" onclick={remove} disabled={!timeline.canAct || !timeline.gitReady || (claudeWeb && busy)}>Remove</button>
      </div>
      {/if}
      {#if !historyOnly && prOpen && timeline.canAct}
        <div class="card switch row">
          <input type="text" class="grow" bind:value={prTitle} aria-label="PR title" />
          {#if t.issue}<label class="row small"><input type="checkbox" bind:checked={prCloses} /> Closes #{t.issue} (else “Part of”)</label>{/if}
          <button class="primary" disabled={!timeline.canAct} onclick={openPr}>{t.cloud ? "Open reviewed draft" : "Push and open draft"}</button>
          <span class="small muted grow">{#if t.cloud}Council verifies the reviewed commit and leaves the PR in draft.{:else}Pushes the reviewed commit to {t.branch} and opens a draft into {t.base}.{/if} Check the current SHA on GitHub before marking it ready.</span>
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
      {#if switching && timeline.canAct}
        <div class="card switch row">
          <span class="small">Stop and continue on</span>
          <select bind:value={switchTo} aria-label="Account">
            <option value="">choose…</option>
            {#each app.accounts.filter((a) => app.accountHealth(a.id) !== "signed_out") as a (a.id)}<option value={a.id}>{a.name}{a.id === t.account_id ? " (current)" : ""}</option>{/each}
          </select>
          {#key JSON.stringify([t.id, t.account_id, t.generation])}
            <WorkerModel projectId={t.project_id} threadId={id} accountId={switchTo} bind:model={switchModel} bind:blocked={switchBlocked} />
          {/key}
          <button class="primary" disabled={!timeline.canAct || !switchTo || switchBlocked} onclick={doSwitch}>Switch</button>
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

    {#if timeline.error}<div class="error-box small">{timeline.error} <button disabled={timeline.loading} onclick={() => timeline.refresh()}>Retry</button></div>{/if}
    {#if tab === "timeline"}
      <div class="scroll" data-pictures bind:this={scroller}>
        {#if v.has_older}
          <OlderMessages {scroller} loading={timeline.loading} error={timeline.error} load={() => void timeline.older()} />
        {/if}
        {#each blocks as b, bi (b.id)}
          {#if b.tools}
            <ToolRun tools={b.tools} active={v.running && bi === blocks.length - 1} />
          {:else}
          {@const i = b.item}
          {#if i.kind === "user"}
            <div class="user" data-item={i.id}>
              <div class="who small muted row"><span class="grow">{i.label}</span><span class="hov"><CopyButton text={i.text} /></span></div>
              {#if !i.status?.startsWith("cloud_")}<DeliveryStatus item={i} />{/if}
              <MessageImages ids={i.data?.images} />
              <Markdown text={i.text} projectId={t.project_id} />
              {#if t.cloud && i.status && deliveryLabels[i.status]}
                <div class="small muted">{deliveryLabels[i.status]}
                  {#if outbox[0]?.id === i.id && recovery[i.status] && t.generation !== undefined &&
                    (historyOnly ? timeline.runningKnown && !v.running && canAcknowledgeHistory(t, i) : v.running)}
                    <button disabled={!timeline.canAct} onclick={() => timeline.mutate(() => api.threadCloudRecover(id, t.generation!, i.id, i.status!))}>{recovery[i.status]}</button>
                  {/if}
                </div>
              {/if}
            </div>
          {:else if i.kind === "assistant"}
            <div class="assistant" data-item={i.id} data-seat={i.thread_id}><Markdown text={i.text} projectId={t.project_id} /><div class="mact"><CopyButton text={i.text} /><button class="ghost tiny" onclick={() => park(i)} disabled={!timeline.canAct || parked[i.id]} title="Put this on the parking lot">{parked[i.id] ? "Parked" : "Park"}</button></div></div>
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
          {:else if i.kind === "approval" && timeline.canAct}
            <div class="approval card" class:open={i.status === "open"}>
              <div class="small muted">{i.status === "open" ? `${account?.name ?? "The worker"} wants to do something outside its permissions` : i.status === "approved_for_thread" ? "Approved for this thread" : `Request ${i.status}`}</div>
              <div><b>{i.text}</b></div>
              {#if inputText(i)}<pre class="io">{inputText(i)}</pre>{/if}
              {#if !historyOnly && timeline.canApprove(i)}
                <div class="row">
                  <button class="primary" disabled={!timeline.canAct} onclick={() => timeline.mutate(() => api.threadAnswer(id, i.id, true))}>Approve</button>
                  <button disabled={!timeline.canAct} onclick={() => timeline.mutate(() => api.threadAnswer(id, i.id, true, true))} title={t.backend === "codex" ? "Codex won't ask again for this kind of action in this session" : "Allow exactly this command for this thread from now on"}>Allow for this thread</button>
                  {#if webHost(i) && t.backend === "claude" && t.generation !== undefined}<button disabled={!timeline.canAct} onclick={() => timeline.mutate(() => alwaysAllow(i))} title="Add it to Settings → Allowed websites, so no worker asks for it again">Always allow {webHost(i)}</button>{/if}
                  <button disabled={!timeline.canAct} onclick={() => timeline.mutate(() => api.threadAnswer(id, i.id, false))}>Deny</button>
                </div>
              {/if}
            </div>
          {:else if i.kind === "denied" && timeline.canAct}
            <div class="approval card">
              <div class="small muted">Blocked by the “{profileLabel[t.profile]}” profile</div>
              <pre class="io">{i.text}</pre>
              {#if !historyOnly}
                {#if i.status === "denied"}<button class="small" disabled={!timeline.canAct} onclick={() => timeline.mutate(() => api.threadRerunDenied(id, i.id))}>Re-run with approval</button>{:else}<span class="small muted">Approved and re-run.</span>{/if}
              {/if}
            </div>
          {:else if i.kind === "image"}
            <div class="card imgitem">
              <div class="small muted">{i.label} shared {i.data?.kind === "concept" ? "concept art" : i.data?.kind === "final" ? "the final result" : "a progress update"}</div>
              <SharedMedia id={String(i.data?.visual)} before={i.data?.before ?? null} mime={i.data?.mime ?? null} caption={i.text} size={320} />
              {#if i.text}<div class="small">{i.text}</div>{/if}
            </div>
          {:else if i.kind === "signoff"}
            <div class="approval card review" class:passed={i.status === "approved"} class:failed={i.status === "changes"}>
              <div class="small muted">Visual sign-off · {i.status === "approved" ? "approved" : "changes requested"}</div>
              <div>{i.text}</div>
            </div>
          {:else if i.kind === "review"}
            <div class="approval card review" class:passed={i.status === "passed"} class:failed={i.status === "failed"}>
              <div class="small muted">Review by {i.label} · {i.status === "stale" ? "stale" : i.status === "passed" ? "passed" : "failed"} at <span class="mono">{String(i.data?.commit ?? "").slice(0, 8)}</span></div>
              <Markdown text={i.text} projectId={t.project_id} />
            </div>
          {:else if i.kind === "note"}
            <div class="system small muted"><ThreadText text={i.text.replace(/^\[Council\]\s*/, "")} projectId={t.project_id} /></div>
          {:else if i.kind === "error"}
            <div class="error-box small"><ThreadText text={i.text} projectId={t.project_id} /></div>
          {:else if i.kind === "system"}
            <div class="system small muted"><ThreadText text={i.text} projectId={t.project_id} /></div>
          {/if}
          {/if}
        {/each}
        {#if (timeline.live[id] ?? "")}
          <div class="assistant live" data-seat={id}><Markdown streaming text={(timeline.live[id] ?? "")} projectId={t.project_id} /><div class="mact" inert><CopyButton text="" /><button class="ghost tiny" disabled>Park</button></div></div>
        {:else if t.status === "working" && !(t.cloud && t.backend === "codex")}
          <div class="small muted working"><span class="dot work"></span> {t.last_activity ?? "Working…"}</div>
        {/if}
        <JumpNav {scroller} {visit} rows={items} history={() => historyOf(timeline.loading, timeline.verified, v?.has_older)} reveal={() => void timeline.older(true)} />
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

    {#if !historyOnly}
    {#each timeline.canAct ? (v.decisions ?? []).filter(d => !d.answer && d.thread_id === id && !projects.decisionsClosed.has(d.id)) : [] as d (d.id)}<DecisionCard {d} canAnswer={() => timeline.canAct} />{/each}
    <div class="composer card" use:imageInput={{ draft, enabled: canAttach, scope }}>
      <Attachments {draft} />
      <textarea rows="2" data-keep-focus="composer" use:dictationTarget={onDictation} bind:value={draft.text} onkeydown={onKey} placeholder={t.cloud && t.status === "done" ? "Send more work to open this worker again…" : t.cloud && t.backend === "codex" ? "Send a follow-up turn to Codex…" : claudeWeb ? "Send a follow-up to Claude on the web…" : busy ? "Message the worker (it reads this mid-task)…" : v.running ? "Message the worker…" : "Send a message to resume the worker…"} aria-label="Message"></textarea>
      <div class="row"><span class="grow small muted">Enter to send · Shift+Enter for a new line · messages are labelled with your name</span><AttachButton {draft} disabled={!canAttach} /><MicButton onText={onDictation} /><button class="primary" onclick={send} disabled={!canSend}>Send</button></div>
    </div>
    {/if}
  </div>
{/if}

<style>
  .history { display: grid; gap: 3px; overflow-wrap: anywhere; }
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
  .switch select { width: auto; }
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
  .live .mact { visibility: hidden; }
  .mact button { font-size: 11.5px; padding: 0 6px; }
  @media (hover: none) { .mact { opacity: 0.7; } }
  .hov { opacity: 0; }
  .user:hover .hov, .hov:focus-within { opacity: 1; }
  @media (hover: none) { .hov { opacity: 0.7; } }
</style>
